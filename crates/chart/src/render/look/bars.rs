//! Columns and bars.

use gridcraft_model::chart_look::{LabelPlace, Stacking};

use super::super::Prim;
use super::super::frame::Bx;
use super::super::trend::TrendLabel;
use super::labels::{self, Label};
use super::plot::{Across, piled};
use super::points::{Scene, Spot, errors, trends};
use super::{Ctx, HAlign, VAlign, colored, stroke};

pub(super) fn draw(ctx: &mut Ctx, scene: &Scene, out: &mut Vec<Label>, equations: &mut Vec<TrendLabel>) {
    let Across::Cats(cats) = &scene.pair.across else { return };
    let g = scene.group;
    let together = if g.stacking == Stacking::None { g.series.len().max(1) } else { 1 };
    // The width of a bar in parts of a category.
    let bars = together as f64;
    let overlap = f64::from(g.overlap);
    let bar = 1.0 / (cats.slots as f64 * (bars - (bars - 1.0) * overlap + f64::from(g.gap)));
    let base = scene.pair.base();
    let piles = piled(g, scene.data, Some(base));
    let first = -(bars - (bars - 1.0) * overlap) * bar / 2.0;
    for (k, (i, points)) in g.series.iter().zip(&piles).enumerate() {
        let Some(look) = scene.look.series.get(*i) else { continue };
        let at = first + if together > 1 { k as f64 * bar * (1.0 - overlap) } else { 0.0 };
        let mut spots: Vec<Option<Spot>> = vec![];
        for (j, p) in points.iter().enumerate() {
            let spot = p.and_then(|(from, to)| {
                let c = cats.point(j)?;
                let turn = if cats.reversed { -1.0 } else { 1.0 };
                let ends = [c + at * turn, c + (at + bar) * turn];
                let v = |v: f64| scene.pair.val.at(v).clamp(0.0, 1.0);
                let (from, end) = (v(from.unwrap_or(base)), v(to));
                let b = between(scene.pair.xy(scene.plot, (ends[0], from)), scene.pair.xy(scene.plot, (ends[1], end)));
                let own = look.points.iter().find(|p| p.at == j).map(|p| p.area);
                let area = own.unwrap_or(look.area);
                let fill = colored(area.fill, Some(scene.color(*i, j)));
                let line = stroke(&area.line, None, 1.0);
                if fill.is_some() || line.is_some() {
                    ctx.out.push(Prim::Rect { x: b.x, y: b.y, w: b.w, h: b.h, fill, stroke: line, radius: 0.0 });
                }
                if points.len() <= labels::MOST
                    && let Some(l) = labels::of(look, j)
                {
                    let lines = labels::lines(l, (scene.data, scene.look), *i, j, None);
                    let place = match l.place {
                        LabelPlace::Auto if g.stacking == Stacking::None => LabelPlace::OutsideEnd,
                        p => p,
                    };
                    out.push(Label { moved: l.moved, ..label(b, scene.pair.flip, end >= from, place, lines, l.text) });
                }
                Some(Spot { c: (ends[0] + ends[1]) / 2.0, x: j as f64 + 1.0, v: to })
            });
            spots.push(spot);
        }
        errors(ctx, scene, *i, &spots);
        equations.extend(trends(ctx, scene, *i, &spots));
    }
}

fn between(a: [f32; 2], b: [f32; 2]) -> Bx {
    Bx { x: a[0].min(b[0]), y: a[1].min(b[1]), w: (a[0] - b[0]).abs(), h: (a[1] - b[1]).abs() }
}

/// The label of a bar that goes up (or right) if `up`.
fn label(b: Bx, flip: bool, up: bool, place: LabelPlace, lines: Vec<String>, text: super::TextLook) -> Label {
    const GAP: f32 = 2.0;
    let (at, align) = match (place, flip) {
        (LabelPlace::OutsideEnd, false) if up => ([b.cx(), b.y - GAP], (HAlign::Center, VAlign::Bottom)),
        (LabelPlace::OutsideEnd, false) => ([b.cx(), b.bottom() + GAP], (HAlign::Center, VAlign::Top)),
        (LabelPlace::OutsideEnd, true) if up => ([b.right() + GAP * 2.0, b.cy()], (HAlign::Left, VAlign::Middle)),
        (LabelPlace::OutsideEnd, true) => ([b.x - GAP * 2.0, b.cy()], (HAlign::Right, VAlign::Middle)),
        (LabelPlace::InsideEnd | LabelPlace::InsideBase, false) if (place == LabelPlace::InsideEnd) == up => {
            ([b.cx(), b.y + GAP], (HAlign::Center, VAlign::Top))
        }
        (LabelPlace::InsideEnd | LabelPlace::InsideBase, false) => ([b.cx(), b.bottom() - GAP], (HAlign::Center, VAlign::Bottom)),
        (LabelPlace::InsideEnd | LabelPlace::InsideBase, true) if (place == LabelPlace::InsideEnd) == up => {
            ([b.right() - GAP * 2.0, b.cy()], (HAlign::Right, VAlign::Middle))
        }
        (LabelPlace::InsideEnd | LabelPlace::InsideBase, true) => ([b.x + GAP * 2.0, b.cy()], (HAlign::Left, VAlign::Middle)),
        _ => ([b.cx(), b.cy()], (HAlign::Center, VAlign::Middle)),
    };
    Label { at, lines, text, align, moved: None }
}
