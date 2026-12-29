//! The icons of icon sets, drawn.

use std::f32::consts::{PI, TAU};

use gridcraft_chart::{Prim, Rgba};

/// The side of the square [`icon`] draws in.
pub const ICON_SIZE: f32 = 16.0;

const RED: Rgba = [0xD6, 0x45, 0x3D, 0xFF];
const YELLOW: Rgba = [0xEA, 0xB3, 0x2C, 0xFF];
const GREEN: Rgba = [0x4F, 0x9E, 0x55, 0xFF];
const GRAY: Rgba = [0x76, 0x76, 0x76, 0xFF];
const LIGHT: Rgba = [0xC8, 0xC8, 0xC8, 0xFF];
const PINK: Rgba = [0xEF, 0xA5, 0x90, 0xFF];
const BLACK: Rgba = [0x40, 0x40, 0x40, 0xFF];
const BLUE: Rgba = [0x3B, 0x74, 0xB9, 0xFF];
const WHITE: Rgba = [0xFF, 0xFF, 0xFF, 0xFF];

fn polygon(pts: &[[f32; 2]], fill: Rgba) -> Prim {
    Prim::Polygon { pts: pts.to_vec(), fill, stroke: None }
}

fn line(pts: &[[f32; 2]], color: Rgba, width: f32) -> Prim {
    Prim::Line { pts: pts.to_vec(), color, width, dash: false }
}

fn circle(r: f32, fill: Rgba) -> Prim {
    Prim::Circle { cx: 8.0, cy: 8.0, r, fill: Some(fill), stroke: None }
}

fn rect([x, y, w, h]: [f32; 4], fill: Rgba) -> Prim {
    Prim::Rect { x, y, w, h, fill: Some(fill), stroke: None, radius: 0.0 }
}

/// An arrow turned `turn` radians clockwise from pointing up.
fn arrow(turn: f32, fill: Rgba) -> Prim {
    let up = [[8.0, 1.5], [14.0, 7.5], [14.0, 9.5], [9.8, 6.6], [9.8, 14.5], [6.2, 14.5], [6.2, 6.6], [2.0, 9.5], [2.0, 7.5]];
    let (sin, cos) = turn.sin_cos();
    polygon(&up.map(|[x, y]: [f32; 2]| [8.0 + (x - 8.0) * cos - (y - 8.0) * sin, 8.0 + (x - 8.0) * sin + (y - 8.0) * cos]), fill)
}

fn cross(color: Rgba, r: f32, width: f32) -> Vec<Prim> {
    vec![line(&[[8.0 - r, 8.0 - r], [8.0 + r, 8.0 + r]], color, width), line(&[[8.0 - r, 8.0 + r], [8.0 + r, 8.0 - r]], color, width)]
}

fn exclamation(color: Rgba, r: f32, width: f32) -> Vec<Prim> {
    vec![line(&[[8.0, 8.0 - r], [8.0, 8.0 + r * 0.3]], color, width), rect([8.0 - width / 2.0, 8.0 + r - width, width, width], color)]
}

fn check(color: Rgba, r: f32, width: f32) -> Vec<Prim> {
    vec![line(&[[8.0 - r, 8.0 + r * 0.1], [8.0 - r * 0.25, 8.0 + r * 0.8], [8.0 + r, 8.0 - r * 0.75]], color, width)]
}

/// Five points of a star, from the top one, clockwise; only its left half if `half`.
fn star(fill: Rgba, half: bool) -> Prim {
    let points = (0..=10).filter(|i| !half || *i == 0 || *i >= 5).map(|i| {
        let (r, a) = (if i % 2 == 0 { 7.0 } else { 2.8 }, i as f32 * PI / 5.0);
        [8.0 + r * a.sin(), 8.4 - r * a.cos()]
    });
    Prim::Polygon { pts: points.collect(), fill, stroke: None }
}

fn pick<T: Copy>(from: &[T], idx: usize) -> Option<T> {
    from.get(idx).or(from.last()).copied()
}

/// The icon `idx` (from that of the lowest values) of `set`, in a square of [`ICON_SIZE`]. A set
/// this doesn't know has circles from red to green.
pub fn icon(set: &str, idx: usize) -> Vec<Prim> {
    let lights = [RED, YELLOW, GREEN];
    let light = pick(&lights, idx).unwrap_or(GRAY);
    let one = |p: Prim| vec![p];
    let with = |first: Prim, rest: Vec<Prim>| std::iter::once(first).chain(rest).collect();
    match set {
        "3Arrows" => one(arrow(pick(&[PI, PI / 2.0, 0.0], idx).unwrap_or(0.0), light)),
        "3ArrowsGray" => one(arrow(pick(&[PI, PI / 2.0, 0.0], idx).unwrap_or(0.0), GRAY)),
        "4Arrows" | "4ArrowsGray" => {
            let color = if set.ends_with("Gray") { GRAY } else { pick(&[RED, YELLOW, YELLOW, GREEN], idx).unwrap_or(GRAY) };
            one(arrow(pick(&[PI, PI * 0.75, PI * 0.25, 0.0], idx).unwrap_or(0.0), color))
        }
        "5Arrows" | "5ArrowsGray" => {
            let color = if set.ends_with("Gray") { GRAY } else { pick(&[RED, YELLOW, YELLOW, YELLOW, GREEN], idx).unwrap_or(GRAY) };
            one(arrow(pick(&[PI, PI * 0.75, PI / 2.0, PI * 0.25, 0.0], idx).unwrap_or(0.0), color))
        }
        "3Flags" => vec![line(&[[4.0, 1.5], [4.0, 15.0]], GRAY, 1.4), polygon(&[[4.7, 1.5], [14.0, 5.5], [4.7, 9.5]], light)],
        "3TrafficLights2" => {
            vec![Prim::Rect { x: 1.0, y: 1.0, w: 14.0, h: 14.0, fill: Some(BLACK), stroke: None, radius: 2.0 }, circle(5.2, light)]
        }
        "3Signs" => match idx {
            0 => one(polygon(&[[8.0, 1.0], [15.0, 8.0], [8.0, 15.0], [1.0, 8.0]], RED)),
            1 => one(polygon(&[[8.0, 1.5], [15.0, 14.5], [1.0, 14.5]], YELLOW)),
            _ => one(circle(6.8, GREEN)),
        },
        "3Symbols" => with(
            circle(7.0, light),
            match idx {
                0 => cross(WHITE, 3.0, 2.0),
                1 => exclamation(WHITE, 4.2, 2.0),
                _ => check(WHITE, 3.8, 2.0),
            },
        ),
        "3Symbols2" => match idx {
            0 => cross(RED, 5.0, 3.0),
            1 => exclamation(YELLOW, 6.2, 3.0),
            _ => check(GREEN, 6.0, 3.0),
        },
        "3Stars" => {
            let outline = Prim::Polygon {
                pts: match star(WHITE, false) {
                    Prim::Polygon { pts, .. } => pts,
                    _ => vec![],
                },
                fill: if idx >= 2 { YELLOW } else { WHITE },
                stroke: Some((YELLOW, 1.0)),
            };
            if idx == 1 { vec![outline, star(YELLOW, true)] } else { vec![outline] }
        }
        "3Triangles" => match idx {
            0 => one(polygon(&[[1.5, 4.5], [14.5, 4.5], [8.0, 11.5]], RED)),
            1 => one(rect([1.5, 6.2, 13.0, 3.6], YELLOW)),
            _ => one(polygon(&[[1.5, 11.5], [14.5, 11.5], [8.0, 4.5]], GREEN)),
        },
        "4RedToBlack" => one(circle(6.8, pick(&[BLACK, LIGHT, PINK, RED], idx).unwrap_or(GRAY))),
        "4TrafficLights" => one(circle(6.8, pick(&[BLACK, RED, YELLOW, GREEN], idx).unwrap_or(GRAY))),
        "4Rating" | "5Rating" => {
            // The four-icon set starts with one bar; the one of five, with none.
            let full = idx + usize::from(set == "4Rating");
            (0..4)
                .map(|i| {
                    let h = 4.0 + 3.2 * i as f32;
                    rect([1.4 + 3.4 * i as f32, 14.5 - h, 2.8, h], if i < full { BLUE } else { LIGHT })
                })
                .collect()
        }
        "5Quarters" => {
            let ring = Prim::Circle { cx: 8.0, cy: 8.0, r: 6.6, fill: Some(WHITE), stroke: Some((BLACK, 1.0)) };
            match idx {
                0 => one(ring),
                4.. => one(circle(7.0, BLACK)),
                _ => vec![
                    ring,
                    Prim::Wedge { cx: 8.0, cy: 8.0, r_outer: 6.6, r_inner: 0.0, a0: 0.0, a1: TAU * idx as f32 / 4.0, fill: BLACK, stroke: None },
                ],
            }
        }
        "5Boxes" => {
            // Filled from the bottom left, clockwise.
            [[1.5, 8.4], [1.5, 1.5], [8.4, 1.5], [8.4, 8.4]]
                .into_iter()
                .enumerate()
                .map(|(i, [x, y])| rect([x, y, 6.1, 6.1], if i < idx { BLUE } else { LIGHT }))
                .collect()
        }
        _ => {
            let n = gridcraft_model::icon_count(set);
            let color = if n == 3 { light } else { pick(&[RED, PINK, YELLOW, GREEN, GREEN], idx).unwrap_or(GRAY) };
            one(circle(6.8, color))
        }
    }
}
