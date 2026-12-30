//! The shadow a file gives to a shape or a picture, as a small image for painters: the figure moved,
//! blurred and in one color.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use craft_drawingml::color::SchemeSlot;
use craft_drawingml::read as dml;
use craft_drawingml::style::{ColorBase, Shadow};
use gridcraft_model::{Color, Image, ObjectSource, PreservedObject, Shape, Theme};

use super::figure::{Cached, Figure, FigurePaint, Segment, cached, figure, picture_frame};
use super::parse_craft_fragment;

/// To be painted under its object. A shape or picture that turns takes it along: `place` is before
/// that turn, and before the flips of a picture, which it doesn't follow.
#[derive(Clone, Debug, PartialEq)]
pub struct ShadowImage {
    pub width: u32,
    pub height: u32,
    /// The opacity of each point, in rows from the top.
    pub alpha: Vec<u8>,
    pub color: Color,
    /// Left, top, width and height, in pixels from the anchor.
    pub place: [f32; 4],
}

/// Most points of a shadow along each side.
const MAX_SIDE: f32 = 600.0;
const PX_PER_PT: f64 = 4.0 / 3.0;

thread_local! {
    static SHADOWS: Cached<Rc<ShadowImage>> = RefCell::default();
}

/// The shadow of `shape`, from its file or, where that leaves it to the theme, from `theme`. A
/// shape without fill nor outline has none.
pub fn shape_shadow(theme: &Theme, shape: &Shape) -> Option<Rc<ShadowImage>> {
    let ObjectSource(Some(from)) = &shape.source else { return None };
    let figure = figure(shape)?;
    let filled = !shape.format.no_fill && (shape.fill != Color::Auto || figure.gradient.is_some());
    let line_like = figure.parts.iter().all(|p| matches!(p.paint, FigurePaint::None | FigurePaint::Line));
    let lined = !shape.format.no_line && (shape.line != Color::Auto || line_like);
    if !filled && !lined {
        return None;
    }
    let width = if lined { shape.format.stroke_width_pt().map_or(1.0, |w| w as f32 * PX_PER_PT as f32).max(0.5) } else { 0.0 };
    let anchor = &shape.anchor;
    let key = key((filled, width.to_bits(), shape.rotation.to_bits(), of_theme(theme)));
    SHADOWS.with(|s| {
        cached(s, from, [anchor.width, anchor.height, key], || {
            let shadow = shadow_of(theme, from)?;
            let ink = silhouette(&figure, filled, width);
            paint(&shadow, &ink, [0.0, 0.0, anchor.width, anchor.height], shape.rotation).map(Rc::new)
        })
    })
}

/// The shadow of `image`, whose points are `rgba` (of `size`) where it isn't opaque everywhere.
pub fn picture_shadow(theme: &Theme, image: &Image, pixels: Option<(&[u8], [u32; 2])>) -> Option<Rc<ShadowImage>> {
    let ObjectSource(Some(from)) = &image.source else { return None };
    let anchor = &image.anchor;
    let clear = pixels.filter(|(rgba, _)| rgba.chunks_exact(4).any(|p| p[3] < 250));
    let key = key((clear.map(|c| c.1), of_theme(theme)));
    SHADOWS.with(|s| {
        cached(s, from, [anchor.width, anchor.height, key], || {
            let shadow = shadow_of(theme, from)?;
            let frame = picture_frame(image);
            let place = frame.map_or([0.0, 0.0, anchor.width, anchor.height], |f| f.place);
            let [x, y, w, h] = place;
            let ink = match clear {
                Some((rgba, [pw, ph])) => {
                    let shown = frame.map_or([0.0, 0.0, 1.0, 1.0], |f| f.shown);
                    let flip = frame.map_or((false, false), |f| (f.flip_h, f.flip_v));
                    Ink::Points { place, shown, flip, rgba, size: [pw, ph] }
                }
                None => Ink::Lines(vec![Contours { lines: vec![vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]]], even_odd: false }]),
            };
            paint(&shadow, &ink, place, frame.map_or(0.0, |f| f.rotation)).map(Rc::new)
        })
    })
}

fn key(of: impl Hash) -> f32 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    f32::from_bits(hasher.finish() as u32)
}

fn of_theme(theme: &Theme) -> Option<usize> {
    theme.formats.as_ref().map(|f| f.as_ptr() as usize)
}

/// The outer shadow in the object's own effects, or in the theme's that it names.
fn shadow_of(theme: &Theme, from: &PreservedObject) -> Option<Shadow> {
    let object = parse_craft_fragment(&from.xml)?;
    if let Some(own) = object.child("xdr:spPr")?.child("a:effectLst") {
        return dml::effects(own).outer_shadow;
    }
    let named = object.child("xdr:style")?.child("a:effectRef")?;
    let index = named.attr_u32("idx").filter(|i| (1..=16).contains(i))? as usize;
    let formats = parse_craft_fragment(theme.formats.as_deref()?)?;
    let style = formats.child("a:effectStyleLst")?.children("a:effectStyle").nth(index - 1)?;
    let mut shadow = dml::effects(style.child("a:effectLst")?).outer_shadow?;
    if let ColorBase::Scheme { slot: SchemeSlot::PhClr } = shadow.color.base {
        shadow.color.base = dml::color(named)?.base;
    }
    Some(shadow)
}

struct Contours {
    lines: Vec<Vec<[f32; 2]>>,
    even_odd: bool,
}

/// What casts a shadow.
enum Ink<'a> {
    Lines(Vec<Contours>),
    Points { place: [f32; 4], shown: [f32; 4], flip: (bool, bool), rgba: &'a [u8], size: [u32; 2] },
}

/// The fill and the outline of a figure.
fn silhouette(figure: &Figure, filled: bool, width: f32) -> Ink<'static> {
    let mut all = vec![];
    for part in &figure.parts {
        let lines = flat(&part.path);
        if width > 0.0 && part.stroke {
            for line in &lines {
                for pair in line.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    let far = (b[0] - a[0]).hypot(b[1] - a[1]);
                    if far > 0.0 {
                        let (dx, dy) = ((b[0] - a[0]) / far * width / 2.0, (b[1] - a[1]) / far * width / 2.0);
                        // Each stretch goes past its ends as much as the line is wide, to join the next.
                        let (a, b) = ([a[0] - dx, a[1] - dy], [b[0] + dx, b[1] + dy]);
                        let quad = vec![[a[0] - dy, a[1] + dx], [b[0] - dy, b[1] + dx], [b[0] + dy, b[1] - dx], [a[0] + dy, a[1] - dx]];
                        all.push(Contours { lines: vec![quad], even_odd: false });
                    }
                }
            }
        }
        let solid = match part.paint {
            FigurePaint::None => false,
            FigurePaint::Fill(_) => filled,
            FigurePaint::Line => width > 0.0,
        };
        if solid {
            all.push(Contours { lines, even_odd: part.even_odd });
        }
    }
    Ink::Lines(all)
}

fn flat(path: &[Segment]) -> Vec<Vec<[f32; 2]>> {
    let mut out: Vec<Vec<[f32; 2]>> = vec![];
    for step in path {
        match *step {
            Segment::Move(p) => out.push(vec![p]),
            Segment::Line(p) => out.last_mut().into_iter().for_each(|l| l.push(p)),
            Segment::Cubic(a, b, c) => {
                let Some(line) = out.last_mut() else { continue };
                let Some(&from) = line.last() else { continue };
                line.extend((1..=12).map(|i| {
                    let t = i as f32 / 12.0;
                    let u = 1.0 - t;
                    [0, 1].map(|k| u * u * u * from[k] + 3.0 * u * u * t * a[k] + 3.0 * u * t * t * b[k] + t * t * t * c[k])
                }));
            }
            Segment::Close => {
                let Some(line) = out.last_mut() else { continue };
                let first = line.first().copied();
                line.extend(first);
                // What follows without a move starts here.
                out.extend(first.map(|p| vec![p]));
            }
        }
    }
    out.retain(|l| l.len() > 1);
    out
}

/// `ink` with the shadow's move, size, slant and blur. `frame` is the object's box, which turns by
/// `rotation` degrees.
fn paint(shadow: &Shadow, ink: &Ink<'_>, frame: [f32; 4], rotation: f32) -> Option<ShadowImage> {
    let color = crate::chart::map_dml_color(&shadow.color)?;
    let opacity = (shadow.color.alpha() as f32).clamp(0.0, 1.0);
    let finite = |v: f64, most: f64| if v.is_finite() { v.clamp(-most, most) as f32 } else { 0.0 };
    let blur = finite(shadow.blur * PX_PER_PT, 500.0).max(0.0);
    // The direction is the page's unless it turns with the shape.
    let direction = shadow.dir - if shadow.rotate_with_shape { 0.0 } else { f64::from(rotation) };
    let (sin, cos) = finite(direction, 1e6).to_radians().sin_cos();
    let far = finite(shadow.dist * PX_PER_PT, 5000.0);
    let (sx, sy) = (finite(shadow.sx, 20.0), finite(shadow.sy, 20.0));
    let slant = |v: f64| finite(v, 89.0).to_radians().tan();
    let (kx, ky) = (slant(shadow.kx), slant(shadow.ky));
    // The point that stays where it is.
    let at = |low: char, high: char| {
        if shadow.align.contains(low) {
            0.0
        } else if shadow.align.contains(high) {
            1.0
        } else {
            0.5
        }
    };
    let (ax, ay) = if shadow.align == "ctr" { (0.5, 0.5) } else { (at('l', 'r'), at('t', 'b')) };
    let (ax, ay) = (frame[0] + frame[2] * ax, frame[1] + frame[3] * ay);
    let put = |p: [f32; 2]| {
        let (x, y) = (p[0] - ax, p[1] - ay);
        [ax + x * sx + y * kx + cos * far, ay + y * sy + x * ky + sin * far]
    };

    let corners = |[x, y, w, h]: [f32; 4]| [[x, y], [x + w, y], [x + w, y + h], [x, y + h]];
    let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut reach = |p: [f32; 2]| bounds = [bounds[0].min(p[0]), bounds[1].min(p[1]), bounds[2].max(p[0]), bounds[3].max(p[1])];
    match ink {
        Ink::Lines(all) => all.iter().flat_map(|c| c.lines.iter().flatten()).for_each(|p| reach(put(*p))),
        Ink::Points { place, .. } => corners(*place).into_iter().for_each(|p| reach(put(p))),
    }
    let room = blur + 1.0;
    let [left, top] = [bounds[0] - room, bounds[1] - room];
    let [w, h] = [bounds[2] + room - left, bounds[3] + room - top];
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) || opacity <= 0.0 {
        return None;
    }
    // An edge without blur is drawn finer than the screen, and a blurred one needs less.
    let scale = (if blur < 1.0 { 3.0 } else { (12.0 / blur).clamp(0.5, 2.0) }).min(MAX_SIDE / w.max(h));
    let (cols, rows) = (((w * scale).ceil() as usize).max(1), ((h * scale).ceil() as usize).max(1));
    let to = |p: [f32; 2]| {
        let p = put(p);
        [(p[0] - left) * scale, (p[1] - top) * scale]
    };
    let mut mask = vec![0f32; cols * rows];
    match ink {
        Ink::Lines(all) => {
            for c in all {
                let lines: Vec<Vec<[f32; 2]>> = c.lines.iter().map(|l| l.iter().map(|p| to(*p)).collect()).collect();
                fill(&mut mask, cols, rows, &lines, c.even_odd);
            }
        }
        Ink::Points { place: [px, py, pw, ph], shown: [l, t, r, b], flip, rgba, size } => {
            // From the shadow back to the picture.
            let det = sx * sy - kx * ky;
            if det.abs() < 1e-4 || *pw <= 0.0 || *ph <= 0.0 {
                return None;
            }
            for (i, v) in mask.iter_mut().enumerate() {
                let x = left + ((i % cols) as f32 + 0.5) / scale - ax - cos * far;
                let y = top + ((i / cols) as f32 + 0.5) / scale - ay - sin * far;
                let (x, y) = ((x * sy - y * kx) / det + ax, (y * sx - x * ky) / det + ay);
                let (mut u, mut w) = ((x - px) / pw, (y - py) / ph);
                if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&w) {
                    continue;
                }
                (u, w) = (if flip.0 { 1.0 - u } else { u }, if flip.1 { 1.0 - w } else { w });
                let (u, w) = (l + (r - l) * u, t + (b - t) * w);
                if (0.0..1.0).contains(&u) && (0.0..1.0).contains(&w) {
                    let (c, k) = ((u * size[0] as f32) as usize, (w * size[1] as f32) as usize);
                    *v = rgba.get((k * size[0] as usize + c) * 4 + 3).map_or(0.0, |a| f32::from(*a) / 255.0);
                }
            }
        }
    }
    soften(&mut mask, cols, rows, blur * scale);
    let alpha = mask.iter().map(|v| (v.clamp(0.0, 1.0) * opacity * 255.0).round() as u8).collect();
    Some(ShadowImage { width: cols as u32, height: rows as u32, alpha, color, place: [left, top, cols as f32 / scale, rows as f32 / scale] })
}

/// Adds to `mask` the part of each point that the lines enclose.
fn fill(mask: &mut [f32], cols: usize, rows: usize, lines: &[Vec<[f32; 2]>], even_odd: bool) {
    const STEPS: usize = 4;
    let sides = || lines.iter().flat_map(|l| l.iter().copied().zip(l.iter().copied().cycle().skip(1)));
    let (low, high) = sides().fold((f32::MAX, f32::MIN), |(a, b), (p, _)| (a.min(p[1]), b.max(p[1])));
    let (first, last) = (low.max(0.0) as usize, (high.max(0.0).ceil() as usize).min(rows));
    let mut row = vec![0f32; cols];
    let mut cuts: Vec<(f32, i32)> = vec![];
    for y in first..last {
        row.fill(0.0);
        for step in 0..STEPS {
            let at = y as f32 + (step as f32 + 0.5) / STEPS as f32;
            cuts.clear();
            for (a, b) in sides() {
                if (a[1] <= at) != (b[1] <= at) {
                    cuts.push((a[0] + (at - a[1]) / (b[1] - a[1]) * (b[0] - a[0]), if a[1] <= at { 1 } else { -1 }));
                }
            }
            cuts.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut winding = 0;
            for pair in cuts.windows(2) {
                winding += pair[0].1;
                if if even_odd { winding % 2 == 0 } else { winding == 0 } {
                    continue;
                }
                let (from, to) = (pair[0].0.clamp(0.0, cols as f32), pair[1].0.clamp(0.0, cols as f32));
                for (x, v) in row.iter_mut().enumerate().take(to.ceil() as usize).skip(from as usize) {
                    *v += ((x + 1) as f32).min(to) - (x as f32).max(from);
                }
            }
        }
        for (m, v) in mask.iter_mut().skip(y * cols).zip(&row) {
            *m = m.max((v / STEPS as f32).min(1.0));
        }
    }
}

/// Blurs up to `radius` away: three means in each direction, which look like a gaussian.
fn soften(mask: &mut [f32], cols: usize, rows: usize, radius: f32) {
    let half = (radius / 3.0).round() as usize;
    if half == 0 {
        return;
    }
    let mut line = vec![];
    let mut mean = |mask: &mut [f32], start: usize, step: usize, count: usize| {
        for _ in 0..3 {
            line.clear();
            line.extend((0..count).map(|i| mask.get(start + i * step).copied().unwrap_or(0.0)));
            let mut sum: f32 = line.iter().take(half).sum();
            for i in 0..count {
                sum += line.get(i + half).copied().unwrap_or(0.0);
                if let Some(v) = mask.get_mut(start + i * step) {
                    *v = sum / (2 * half + 1) as f32;
                }
                sum -= i.checked_sub(half).and_then(|i| line.get(i)).copied().unwrap_or(0.0);
            }
        }
    };
    (0..rows).for_each(|y| mean(mask, y * cols, 1, cols));
    (0..cols).for_each(|x| mean(mask, x, cols, rows));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_model::{Anchor, ReadObject, ShapeKind};
    use std::sync::Arc;

    fn boxed(effects: &str, style: &str) -> Shape {
        let xml = format!(
            r#"<xdr:sp xmlns:xdr="x" xmlns:a="a"><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{effects}</xdr:spPr>{style}</xdr:sp>"#
        );
        let anchor = Anchor { width: 40.0, height: 20.0, ..Default::default() };
        let mut shape = Shape {
            id: 0,
            kind: ShapeKind::Rectangle,
            anchor,
            fill: Color::Rgb(0xFF0000),
            line: Color::Auto,
            text: String::new(),
            format: Default::default(),
            rotation: 0.0,
            math: Default::default(),
            source: Default::default(),
        };
        let read = ReadObject::Shape(Box::new(shape.clone()));
        shape.source = ObjectSource(Some(Arc::new(PreservedObject { xml, client_data: None, links: vec![], size: (40.0, 20.0), read })));
        shape
    }

    fn at(s: &ShadowImage, x: f32, y: f32) -> u8 {
        let (c, r) = ((x - s.place[0]) / s.place[2] * s.width as f32, (y - s.place[1]) / s.place[3] * s.height as f32);
        s.alpha[r as usize * s.width as usize + c as usize]
    }

    #[test]
    fn a_shadow_is_the_figure_moved_and_blurred() {
        let theme = Theme::default();
        // 9525 is a pixel: 10 to the right.
        let effects = |dir: u32, blur: u32| {
            format!(
                r#"<a:effectLst><a:outerShdw blurRad="{blur}" dist="95250" dir="{dir}" algn="tl" rotWithShape="0"><a:srgbClr val="112233"><a:alpha val="40000"/></a:srgbClr></a:outerShdw></a:effectLst>"#
            )
        };
        let shape = boxed(&effects(0, 0), "");
        let shadow = shape_shadow(&theme, &shape).unwrap();
        assert_eq!(shadow.color, Color::Rgb(0x112233));
        assert_eq!((at(&shadow, 12.0, 10.0), at(&shadow, 48.0, 10.0), at(&shadow, 9.5, 10.0)), (102, 102, 0));
        // The direction is the page's: below the shape when it is on its side.
        let turned = shape_shadow(&theme, &Shape { rotation: 90.0, ..shape }).unwrap();
        assert_eq!((at(&turned, 20.0, -8.0), at(&turned, 20.0, 10.5)), (102, 0));
        // A blurred edge fades around where it was.
        let soft = shape_shadow(&theme, &boxed(&effects(0, 95_250), "")).unwrap();
        let edge = [2.0, 8.0, 10.0, 13.0, 25.0].map(|x| at(&soft, x, 10.0));
        assert!(edge.is_sorted() && edge[0] < 10 && edge[4] > 85, "{edge:?}");
        // Without fill nor outline there is nothing to cast one.
        let mut empty = boxed(&effects(0, 0), "");
        empty.format.no_fill = true;
        assert!(shape_shadow(&theme, &empty).is_none());
    }

    #[test]
    fn the_theme_has_the_shadow_a_style_names() {
        let list = r#"<a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst><a:outerShdw dist="95250" dir="5400000"><a:schemeClr val="phClr"/></a:outerShdw></a:effectLst></a:effectStyle>"#;
        let formats = format!(r#"<a:fmtScheme xmlns:a="a"><a:effectStyleLst>{list}</a:effectStyleLst></a:fmtScheme>"#);
        let theme = Theme { formats: Some(formats.into()), ..Default::default() };
        let style = |i: u32| format!(r#"<xdr:style><a:effectRef idx="{i}"><a:schemeClr val="accent2"/></a:effectRef></xdr:style>"#);
        assert_eq!(shape_shadow(&theme, &boxed("", &style(2))).unwrap().color, Color::Theme(5, 0));
        assert!(shape_shadow(&theme, &boxed("", &style(1))).is_none() && shape_shadow(&theme, &boxed("", &style(0))).is_none());
        assert!(shape_shadow(&theme, &boxed("<a:effectLst/>", &style(2))).is_none());
    }
}
