//! How a file draws its shapes and pictures, beyond what the model holds: the outline of any
//! figure, line ends, gradients, transparency, and the crop and turn of a picture. For painters.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use craft_drawingml::custgeom::{CustomPath, parse_path, read_cust_geom};
use craft_drawingml::part::NoSource;
use craft_drawingml::preset::{self, FillMode};
use craft_drawingml::read as dml;
use craft_drawingml::style::{Fill, GradientShape, Line, LineEnd};
use craft_xml::El;
use gridcraft_model::{Color, Image, ObjectSource, PreservedObject, ReadObject, Shape, ShapeKind};
use kurbo::PathEl;

use super::parse_craft_fragment;
use crate::tables::EMU_PER_PX;

/// A shape as its file draws it, in pixels from the top left corner of its anchor and before its
/// rotation, which is about the anchor's centre.
#[derive(Clone, Debug, PartialEq)]
pub struct Figure {
    /// In the order to paint them.
    pub parts: Vec<FigurePart>,
    /// Where the text goes: left, top, width and height.
    pub text: [f32; 4],
    /// Paints the fill instead of the shape's color.
    pub gradient: Option<FigureGradient>,
    /// Opacity of the fill and of the outline.
    pub fill_alpha: f32,
    pub line_alpha: f32,
    /// Lengths on and off along the outline; empty for a solid one.
    pub dash: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FigurePart {
    pub path: Vec<Segment>,
    pub paint: FigurePaint,
    /// Whether it has the shape's outline.
    pub stroke: bool,
    pub even_odd: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FigurePaint {
    None,
    /// The shape's fill, mixed with white (above 0) or black (below 0) in this proportion.
    Fill(f32),
    /// The color of the outline, as the head of an arrow.
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Move([f32; 2]),
    Line([f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FigureGradient {
    /// Position from 0 to 1, color and opacity.
    pub stops: Vec<(f32, Color, f32)>,
    pub shape: FigureGradientShape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FigureGradientShape {
    Linear { from: [f32; 2], to: [f32; 2] },
    Radial { center: [f32; 2], radius: [f32; 2] },
}

/// How a file places a picture in its anchor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PictureFrame {
    /// The part of the picture that is shown, as left, top, right and bottom from 0 to 1 of its
    /// size. Outside of that range there is an empty margin.
    pub shown: [f32; 4],
    /// Where it goes before it turns: left, top, width and height, in pixels from the anchor.
    pub place: [f32; 4],
    /// Degrees clockwise about the anchor's centre, after the flips.
    pub rotation: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    pub alpha: f32,
}

/// Most figures remembered between paints.
const MAX_CACHED: usize = 1024;

pub(super) type Key = (*const PreservedObject, [u32; 3]);
pub(super) type Cached<T> = RefCell<HashMap<Key, (Weak<PreservedObject>, Option<T>)>>;

thread_local! {
    static FIGURES: Cached<Rc<Figure>> = RefCell::new(HashMap::new());
    static FRAMES: Cached<PictureFrame> = RefCell::new(HashMap::new());
}

/// What `make` gives for the object, made once while the object is alive and `sizes` are the same.
pub(super) fn cached<T: Clone>(cache: &Cached<T>, from: &Arc<PreservedObject>, sizes: [f32; 3], make: impl FnOnce() -> Option<T>) -> Option<T> {
    let key = (Arc::as_ptr(from), sizes.map(f32::to_bits));
    if let Some((alive, made)) = cache.borrow().get(&key)
        && alive.strong_count() > 0
    {
        return made.clone();
    }
    let made = make();
    let mut cache = cache.borrow_mut();
    if cache.len() >= MAX_CACHED {
        cache.clear();
    }
    cache.insert(key, (Arc::downgrade(from), made.clone()));
    made
}

/// How the file of `shape` draws it. `None` for a shape that isn't from a file, or that has another
/// figure now: its [`ShapeKind`] says all.
pub fn figure(shape: &Shape) -> Option<Rc<Figure>> {
    let ObjectSource(Some(from)) = &shape.source else { return None };
    let ReadObject::Shape(read) = &from.read else { return None };
    if read.kind != shape.kind || matches!(shape.kind, ShapeKind::Ink | ShapeKind::Equation | ShapeKind::Icon) {
        return None;
    }
    let width = shape.format.stroke_width_pt().map_or(1.0, |w| w as f32 * 4.0 / 3.0);
    let (w, h) = (shape.anchor.width, shape.anchor.height);
    let mut figure = FIGURES.with(|f| cached(f, from, [w, h, width], || build(from, w, h, width).map(Rc::new)))?;
    // What the user has changed is no longer what the file has.
    if (figure.gradient.is_some() || figure.fill_alpha < 1.0) && (read.fill != shape.fill || read.format.no_fill != shape.format.no_fill) {
        let own = Rc::make_mut(&mut figure);
        (own.gradient, own.fill_alpha) = (None, 1.0);
    }
    if figure.line_alpha < 1.0 && read.line != shape.line {
        Rc::make_mut(&mut figure).line_alpha = 1.0;
    }
    Some(figure)
}

/// How the file of `image` places it, unless it is whole and straight.
pub fn picture_frame(image: &Image) -> Option<PictureFrame> {
    let ObjectSource(Some(from)) = &image.source else { return None };
    let ReadObject::Picture { data, .. } = &from.read else { return None };
    if !Arc::ptr_eq(data, &image.data) && *data != image.data {
        return None;
    }
    let (w, h) = (image.anchor.width, image.anchor.height);
    FRAMES.with(|f| cached(f, from, [w, h, 0.0], || frame(from, w, h)))
}

fn frame(from: &PreservedObject, w: f32, h: f32) -> Option<PictureFrame> {
    let object = parse_craft_fragment(&from.xml)?;
    let fill = object.child("xdr:blipFill")?;
    let inset = |name: &str| {
        let rect = fill.child(name);
        ["l", "t", "r", "b"].map(|side| rect.and_then(|r| dml::pct(r, side)).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(-100.0, 100.0) as f32)
    };
    let crop = inset("a:srcRect");
    let mut shown = [crop[0], crop[1], 1.0 - crop[2], 1.0 - crop[3]];
    if shown[0] >= shown[2] || shown[1] >= shown[3] {
        shown = [0.0, 0.0, 1.0, 1.0];
    }
    let turn = Turn::read(&object, from.size, w, h);
    let place = [turn.x, turn.y, turn.w, turn.h];
    let alpha = fill.child("a:blip").and_then(|b| b.child("a:alphaModFix")).and_then(|a| dml::pct(a, "amt")).unwrap_or(1.0);
    let frame = PictureFrame { shown, place, rotation: turn.rotation, flip_h: turn.flip_h, flip_v: turn.flip_v, alpha: alpha.clamp(0.0, 1.0) as f32 };
    let plain = PictureFrame { shown: [0.0, 0.0, 1.0, 1.0], place: [0.0, 0.0, w, h], rotation: 0.0, flip_h: false, flip_v: false, alpha: 1.0 };
    (frame != plain).then_some(frame)
}

/// The box of an object before it turns, and how it turns.
struct Turn {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rotation: f32,
    flip_h: bool,
    flip_v: bool,
}

/// Whether the cells of an anchor of `size` are those of the object once turned: Excel swaps width
/// and height for one that is nearer to lying on its side than to standing. The size in the
/// object's own `a:xfrm` tells, as not every program does it.
pub(super) fn on_its_side(xfrm: &El, size: (f32, f32)) -> bool {
    let (place, _) = dml::xfrm(xfrm);
    if !(45.0..135.0).contains(&place.rot.rem_euclid(180.0)) {
        return false;
    }
    let far = |w: f32, h: f32| (place.w * 4.0 / 3.0 - f64::from(w)).abs() + (place.h * 4.0 / 3.0 - f64::from(h)).abs();
    far(size.1, size.0) < far(size.0, size.1)
}

impl Turn {
    fn read(object: &El, size: (f32, f32), w: f32, h: f32) -> Turn {
        let Some(xfrm) = object.child("xdr:spPr").and_then(|sp| sp.child("a:xfrm")) else {
            return Turn { x: 0.0, y: 0.0, w, h, rotation: 0.0, flip_h: false, flip_v: false };
        };
        let (place, _) = dml::xfrm(xfrm);
        let rotation = place.rot.rem_euclid(360.0) as f32;
        let (flip_h, flip_v) = (place.flip_h, place.flip_v);
        if on_its_side(xfrm, size) {
            Turn { x: (w - h) / 2.0, y: (h - w) / 2.0, w: h, h: w, rotation, flip_h, flip_v }
        } else {
            Turn { x: 0.0, y: 0.0, w, h, rotation, flip_h, flip_v }
        }
    }

    /// A point of the box where it goes.
    fn put(&self, x: f64, y: f64) -> [f32; 2] {
        let (x, y) = (x as f32, y as f32);
        [self.x + if self.flip_h { self.w - x } else { x }, self.y + if self.flip_v { self.h - y } else { y }]
    }
}

fn paint(mode: FillMode) -> FigurePaint {
    match mode {
        FillMode::Norm => FigurePaint::Fill(0.0),
        FillMode::None => FigurePaint::None,
        FillMode::Lighten => FigurePaint::Fill(0.4),
        FillMode::LightenLess => FigurePaint::Fill(0.2),
        FillMode::Darken => FigurePaint::Fill(-0.4),
        FillMode::DarkenLess => FigurePaint::Fill(-0.2),
    }
}

fn build(from: &PreservedObject, w: f32, h: f32, width: f32) -> Option<Figure> {
    let object = parse_craft_fragment(&from.xml)?;
    let sp = object.child("xdr:spPr")?;
    let turn = Turn::read(&object, from.size, w, h);
    let (bw, bh) = (f64::from(turn.w), f64::from(turn.h));
    let mut text = [turn.x, turn.y, turn.w, turn.h];
    let mut parts = Vec::new();
    if let Some(custom) = sp.child("a:custGeom") {
        let ext = (bw * EMU_PER_PX, bh * EMU_PER_PX);
        parts.extend(read_cust_geom(custom, ext.0, ext.1).iter().map(|p| custom_part(p, ext, &turn)));
    } else {
        let geometry = sp.child("a:prstGeom");
        let name = geometry.and_then(|g| g.attr("prst")).unwrap_or("rect");
        let adjust = adjusts(name, geometry);
        let made = preset::build(name, bw, bh, &adjust).or_else(|| preset::build("rect", bw, bh, &[]))?;
        for sub in &made.paths {
            let path = segments(sub.path.elements(), &turn);
            parts.push(FigurePart { path, paint: paint(sub.fill), stroke: sub.stroke, even_odd: sub.even_odd });
        }
        let (a, b) = (turn.put(made.text_rect.x0, made.text_rect.y0), turn.put(made.text_rect.x1, made.text_rect.y1));
        text = [a[0].min(b[0]), a[1].min(b[1]), (a[0] - b[0]).abs(), (a[1] - b[1]).abs()];
    }
    parts.retain(|p| p.path.iter().flat_map(points).flatten().all(|v| v.is_finite()));
    let line = sp.child("a:ln").map(|ln| dml::line(&mut NoSource, ln)).unwrap_or_default();
    line_ends(&mut parts, &line, width);
    let (gradient, fill_alpha) = match dml::fill_of(&mut NoSource, sp) {
        Some(Fill::Gradient(g)) => (gradient(&g, &turn), 1.0),
        Some(Fill::Solid { color }) => (None, color.alpha() as f32),
        _ => (None, 1.0),
    };
    let line_alpha = if let Some(Fill::Solid { color }) = &line.fill { color.alpha() as f32 } else { 1.0 };
    // A hairline still has dashes that can be told apart.
    let dash = line.dash.map(|d| d.pattern().iter().map(|v| *v as f32 * width.max(1.0)).collect()).unwrap_or_default();
    Some(Figure { parts, text, gradient, fill_alpha, line_alpha, dash })
}

/// The adjust values of a preset figure, with its own where the file has none.
fn adjusts(name: &str, geometry: Option<&El>) -> Vec<f64> {
    let mut values = preset::adjust_defaults(name).to_vec();
    let guides = geometry.and_then(|g| g.child("a:avLst")).into_iter().flat_map(El::elements);
    for guide in guides {
        let value = guide.attr("fmla").and_then(|f| f.trim().strip_prefix("val")).and_then(|v| v.trim().parse::<f64>().ok());
        let number = guide.attr("name").and_then(|n| n.strip_prefix("adj"));
        let index = match number {
            Some("") => Some(0),
            Some(n) => n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)),
            None => None,
        };
        if let (Some(value), Some(index)) = (value, index)
            && let Some(slot) = values.get_mut(index)
        {
            *slot = value;
        }
    }
    values
}

fn segments(path: &[PathEl], turn: &Turn) -> Vec<Segment> {
    let mut last = kurbo::Point::ZERO;
    let put = |p: kurbo::Point| turn.put(p.x, p.y);
    let mut out = Vec::with_capacity(path.len());
    for step in path {
        out.push(match *step {
            PathEl::MoveTo(p) => {
                last = p;
                Segment::Move(put(p))
            }
            PathEl::LineTo(p) => {
                last = p;
                Segment::Line(put(p))
            }
            PathEl::QuadTo(a, p) => {
                let (c1, c2) = (last + (a - last) * (2.0 / 3.0), p + (a - p) * (2.0 / 3.0));
                last = p;
                Segment::Cubic(put(c1), put(c2), put(p))
            }
            PathEl::CurveTo(a, b, p) => {
                last = p;
                Segment::Cubic(put(a), put(b), put(p))
            }
            PathEl::ClosePath => Segment::Close,
        });
    }
    out
}

fn custom_part(p: &CustomPath, ext: (f64, f64), turn: &Turn) -> FigurePart {
    // A path without a space of its own is in the units of the shape.
    let scale = |own: f64, ext: f64, size: f32| f64::from(size) / if own > 0.0 { own } else { ext.max(1.0) };
    let (sx, sy) = (scale(p.w, ext.0, turn.w), scale(p.h, ext.1, turn.h));
    let mut path = Vec::new();
    for (step, v) in parse_path(&p.d) {
        let at = |i: usize| kurbo::Point::new(v.get(i).copied().unwrap_or(0.0) * sx, v.get(i + 1).copied().unwrap_or(0.0) * sy);
        path.push(match step {
            'M' => PathEl::MoveTo(at(0)),
            'L' => PathEl::LineTo(at(0)),
            'C' => PathEl::CurveTo(at(0), at(2), at(4)),
            'Q' => PathEl::QuadTo(at(0), at(2)),
            _ => PathEl::ClosePath,
        });
    }
    FigurePart { path: segments(&path, turn), paint: paint(p.fill), stroke: p.stroke, even_odd: true }
}

/// The points of a segment, the last one where it ends.
fn points(segment: &Segment) -> Vec<[f32; 2]> {
    match *segment {
        Segment::Move(p) | Segment::Line(p) => vec![p],
        Segment::Cubic(a, b, p) => vec![a, b, p],
        Segment::Close => vec![],
    }
}

/// The heads of an open outline.
fn line_ends(parts: &mut Vec<FigurePart>, line: &Line, width: f32) {
    let shown = |end: &Option<LineEnd>| end.clone().filter(|e| e.kind != "none");
    let (head, tail) = (shown(&line.head), shown(&line.tail));
    if head.is_none() && tail.is_none() {
        return;
    }
    let Some(open) = parts.iter_mut().find(|p| p.stroke && p.path.len() > 1 && !p.path.contains(&Segment::Close)) else { return };
    let all: Vec<[f32; 2]> = open.path.iter().flat_map(points).collect();
    let mut made = Vec::new();
    if let (Some(end), Some(&tip)) = (head, all.first())
        && let Some((part, back)) = line_end(&end, tip, all.iter().copied(), width)
    {
        if let (Some(Segment::Move(start)), Some(Segment::Line(_))) = (open.path.first().copied(), open.path.get(1)) {
            open.path[0] = Segment::Move([start[0] + back[0], start[1] + back[1]]);
        }
        made.push(part);
    }
    if let (Some(end), Some(&tip)) = (tail, all.last())
        && let Some((part, back)) = line_end(&end, tip, all.iter().rev().copied(), width)
    {
        if let Some(Segment::Line(last)) = open.path.last_mut() {
            *last = [last[0] + back[0], last[1] + back[1]];
        }
        made.push(part);
    }
    parts.extend(made);
}

/// A head with its tip at `tip`, of a line that goes on through `points`, and how much shorter the
/// line has to be not to show past the tip.
fn line_end(end: &LineEnd, tip: [f32; 2], mut points: impl Iterator<Item = [f32; 2]>, width: f32) -> Option<(FigurePart, [f32; 2])> {
    let next = points.find(|p| (p[0] - tip[0]).hypot(p[1] - tip[1]) > 0.01)?;
    let (dx, dy) = (next[0] - tip[0], next[1] - tip[1]);
    let far = dx.hypot(dy);
    let (dx, dy) = (dx / far, dy / far);
    // The heads of a line under 2 points are those of one of 2 points.
    let size = |s: &str| {
        width.max(8.0 / 3.0)
            * if s == "sm" {
                2.0
            } else if s == "lg" {
                5.0
            } else {
                3.0
            }
    };
    let (len, half) = (size(&end.len), size(&end.w) / 2.0);
    // `along` the line from the tip and `aside` of it.
    let at = |along: f32, aside: f32| [tip[0] + dx * along - dy * aside, tip[1] + dy * along + dx * aside];
    let polygon = |pts: &[[f32; 2]]| {
        let mut path: Vec<Segment> = pts.iter().enumerate().map(|(i, p)| if i == 0 { Segment::Move(*p) } else { Segment::Line(*p) }).collect();
        path.push(Segment::Close);
        path
    };
    let (path, short) = match end.kind.as_str() {
        "arrow" => {
            let path = vec![Segment::Move(at(len, half)), Segment::Line(tip), Segment::Line(at(len, -half))];
            return Some((FigurePart { path, paint: FigurePaint::None, stroke: true, even_odd: false }, [0.0, 0.0]));
        }
        "stealth" => (polygon(&[tip, at(len, half), at(len * 0.6, 0.0), at(len, -half)]), len * 0.6),
        "diamond" => (polygon(&[at(-len / 2.0, 0.0), at(0.0, half), at(len / 2.0, 0.0), at(0.0, -half)]), 0.0),
        "oval" => {
            const K: f32 = 0.552_284_8;
            let (a, k, m) = (len / 2.0, len / 2.0 * K, half * K);
            let path = vec![
                Segment::Move(at(a, 0.0)),
                Segment::Cubic(at(a, m), at(k, half), at(0.0, half)),
                Segment::Cubic(at(-k, half), at(-a, m), at(-a, 0.0)),
                Segment::Cubic(at(-a, -m), at(-k, -half), at(0.0, -half)),
                Segment::Cubic(at(k, -half), at(a, -m), at(a, 0.0)),
                Segment::Close,
            ];
            (path, 0.0)
        }
        _ => (polygon(&[tip, at(len, half), at(len, -half)]), len * 0.9),
    };
    let short = short.min(far);
    Some((FigurePart { path, paint: FigurePaint::Line, stroke: false, even_odd: false }, [dx * short, dy * short]))
}

fn gradient(g: &craft_drawingml::style::Gradient, turn: &Turn) -> Option<FigureGradient> {
    let stops: Vec<_> =
        g.sorted_stops().iter().filter_map(|s| Some((s.pos as f32, crate::chart::map_dml_color(&s.color)?, s.color.alpha() as f32))).collect();
    if stops.is_empty() {
        return None;
    }
    let (w, h) = (f64::from(turn.w), f64::from(turn.h));
    let shape = match &g.shape {
        Some(GradientShape::Path { focus, .. }) => {
            let part = |a: f64, b: f64| ((a + 1.0 - b) / 2.0).clamp(0.0, 1.0);
            let (x, y) = (part(focus[0], focus[2]), part(focus[1], focus[3]));
            // Up to the corner that is furthest.
            let radius = |at: f64, size: f64| (at.max(1.0 - at) * size * std::f64::consts::SQRT_2) as f32;
            FigureGradientShape::Radial { center: turn.put(x * w, y * h), radius: [radius(x, w), radius(y, h)] }
        }
        linear => {
            let angle = if let Some(GradientShape::Linear { angle, .. }) = linear { *angle } else { 90.0 };
            let (sin, cos) = angle.to_radians().sin_cos();
            let half = ((w * cos).abs() + (h * sin).abs()) / 2.0;
            let at = |side: f64| turn.put(w / 2.0 + cos * half * side, h / 2.0 + sin * half * side);
            FigureGradientShape::Linear { from: at(-1.0), to: at(1.0) }
        }
    };
    Some(FigureGradient { stops, shape })
}
