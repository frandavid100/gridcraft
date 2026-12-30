//! The objects of a group, for painters: the group itself is kept as it was.

use craft_xml::El;
use gridcraft_model::{Anchor, GroupPart, Image, ReadObject, Shape};

use super::source::{Keeper, hidden};
use super::{UNKNOWN_MIME, from_craft_el, image_ext, mime_for, read_shape};
use crate::IoError;
use crate::package::Rel;
use crate::read::Ctx;
use crate::tables::EMU_PER_PX;

/// Most groups inside of one another.
pub(super) const MAX_DEPTH: usize = 32;

/// A box in the space the children of a group are placed in, and where it is on the sheet.
#[derive(Clone, Copy)]
pub(super) struct Space {
    pub(super) from: [f64; 4],
    pub(super) to: [f64; 4],
}

impl Space {
    pub(super) fn place(&self, [x, y, w, h]: [f64; 4]) -> [f64; 4] {
        let scale = |to: f64, from: f64| if from > 0.0 { to / from } else { 1.0 };
        let (sx, sy) = (scale(self.to[2], self.from[2]), scale(self.to[3], self.from[3]));
        [self.to[0] + (x - self.from[0]) * sx, self.to[1] + (y - self.from[1]) * sy, w * sx, h * sy]
    }
}

/// The attributes `names` of the child `tag` of an `a:xfrm`.
pub(super) fn pair(xfrm: &El, tag: &str, names: [&str; 2]) -> Option<[f64; 2]> {
    let e = xfrm.child(tag)?;
    let read = |name: &str| e.attr(name)?.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    Some([read(names[0])?, read(names[1])?])
}

pub(super) fn place_of(xfrm: &El) -> Option<[f64; 4]> {
    let ([x, y], [w, h]) = (pair(xfrm, "a:off", ["x", "y"])?, pair(xfrm, "a:ext", ["cx", "cy"])?);
    Some([x, y, w, h])
}

/// The objects of `group`, which is at `anchor`, with the anchors that place them there.
pub fn parts(cx: &mut Ctx<'_>, rels: &[Rel], keeper: &mut Keeper, group: &El, anchor: &Anchor) -> Result<Vec<GroupPart>, IoError> {
    let mut out = vec![];
    let to = [0.0, 0.0, f64::from(anchor.width) * EMU_PER_PX, f64::from(anchor.height) * EMU_PER_PX];
    walk(cx, rels, keeper, group, anchor, to, 0, &mut out)?;
    Ok(out)
}

/// What the diagram (SmartArt) in `frame`, a graphic frame at `anchor`, looks like: the shapes
/// that the application that laid it out left beside its data.
pub fn diagram(cx: &mut Ctx<'_>, rels: &[Rel], frame: &El, anchor: &Anchor) -> Result<Vec<GroupPart>, IoError> {
    let target = |id: &str| rels.iter().find(|r| r.id == id && !r.external).map(|r| r.target.clone());
    let data = frame.descendants().find(|e| e.local() == "relIds").and_then(|e| target(e.attr("r:dm")?));
    let Some(data) = data.map(|t| cx.pkg.read(&t)).transpose()?.flatten() else { return Ok(vec![]) };
    let Some(part) = crate::passthrough::diagram_look(&data).and_then(|id| target(&id)) else { return Ok(vec![]) };
    let Some(bytes) = cx.pkg.read(&part)? else { return Ok(vec![]) };
    let Ok(mut root) = super::parse(&bytes) else { return Ok(vec![]) };
    as_sheet_objects(&mut root);
    let Some(tree) = root.child("xdr:spTree") else { return Ok(vec![]) };
    let rels = cx.pkg.rels(&part)?;
    let mut keeper = Keeper::new(crate::passthrough::link_rels(cx, &part));
    let size = [0.0, 0.0, f64::from(anchor.width) * EMU_PER_PX, f64::from(anchor.height) * EMU_PER_PX];
    let mut out = vec![];
    children(cx, &rels, &mut keeper, tree, anchor, Space { from: size, to: size }, 0, &mut out)?;
    Ok(out)
}

/// The names of a diagram's drawing (`dsp:sp`) as those of a sheet's (`xdr:sp`). The parser names
/// the elements of a namespace it doesn't know `?:`.
fn as_sheet_objects(e: &mut El) {
    if let Some(local) = e.name.strip_prefix("?:") {
        e.name = format!("xdr:{local}").into();
    }
    e.elements_mut().for_each(as_sheet_objects);
}

#[allow(clippy::too_many_arguments)]
fn walk(
    cx: &mut Ctx<'_>,
    rels: &[Rel],
    keeper: &mut Keeper,
    group: &El,
    anchor: &Anchor,
    to: [f64; 4],
    depth: usize,
    out: &mut Vec<GroupPart>,
) -> Result<(), IoError> {
    let xfrm = group.child("xdr:grpSpPr").and_then(|p| p.child("a:xfrm"));
    let inner = xfrm.and_then(|x| Some((pair(x, "a:chOff", ["x", "y"])?, pair(x, "a:chExt", ["cx", "cy"])?)));
    let Some(from) = inner.map(|([x, y], [w, h])| [x, y, w, h]).or_else(|| xfrm.and_then(place_of)) else { return Ok(()) };
    children(cx, rels, keeper, group, anchor, Space { from, to }, depth, out)
}

/// [`walk`] for the objects in `group`, placed by `space`.
#[allow(clippy::too_many_arguments)]
fn children(
    cx: &mut Ctx<'_>,
    rels: &[Rel],
    keeper: &mut Keeper,
    group: &El,
    anchor: &Anchor,
    space: Space,
    depth: usize,
    out: &mut Vec<GroupPart>,
) -> Result<(), IoError> {
    for child in group.elements() {
        let own = match child.name.as_str() {
            "xdr:sp" | "xdr:cxnSp" | "xdr:pic" => child.child("xdr:spPr").and_then(|p| p.child("a:xfrm")),
            "xdr:grpSp" => child.child("xdr:grpSpPr").and_then(|p| p.child("a:xfrm")),
            "xdr:graphicFrame" => child.child("xdr:xfrm"),
            _ => None,
        };
        let Some(place) = own.and_then(place_of).filter(|_| hidden(child).is_none()) else { continue };
        let [x, y, w, h] = space.place(place);
        if child.name == "xdr:grpSp" {
            if depth < MAX_DEPTH {
                walk(cx, rels, keeper, child, anchor, [x, y, w, h], depth + 1, out)?;
            }
            continue;
        }
        let px = |v: f64| (v / EMU_PER_PX) as f32;
        let at = Anchor { dx: anchor.dx + px(x), dy: anchor.dy + px(y), width: px(w), height: px(h), ..*anchor };
        let target = |id: Option<&str>| rels.iter().find(|r| Some(r.id.as_str()) == id && !r.external).map(|r| r.target.clone());
        match child.name.as_str() {
            "xdr:pic" => {
                let Some(target) = target(child.child("xdr:blipFill").and_then(|f| f.child("a:blip")).and_then(|b| b.attr("r:embed"))) else {
                    continue;
                };
                // A damaged one is left out, as the group is when it is kept.
                let data = match cx.pkg.read(&target) {
                    Ok(Some(data)) => data,
                    Err(e @ IoError::TooLarge(_)) => return Err(e),
                    Ok(None) | Err(_) => continue,
                };
                let data = std::sync::Arc::new(data);
                let mime = match mime_for(&target) {
                    UNKNOWN_MIME => mime_for(&format!("x.{}", image_ext(UNKNOWN_MIME, &data))),
                    known => known,
                };
                let source = keeper.keep_part(child, &at, ReadObject::Picture { data: data.clone(), alt: String::new() });
                out.push(GroupPart::Image(Box::new(Image { id: 0, anchor: at, data, mime: mime.to_string(), alt: String::new(), source })));
            }
            "xdr:graphicFrame" if child.descendants().any(|e| e.local() == "relIds") => out.extend(diagram(cx, rels, child, &at)?),
            "xdr:graphicFrame" => {
                let id =
                    child.child("a:graphic").and_then(|g| g.child("a:graphicData")).and_then(|d| d.child("c:chart")).and_then(|c| c.attr("r:id"));
                let Some(xml) = target(id).map(|t| cx.optional_xml(&t)).transpose()?.flatten() else { continue };
                if let Some((mut chart, _)) = crate::chart::read_chart_with_budget(&xml, &mut cx.chart_budget) {
                    chart.anchor = at;
                    out.push(GroupPart::Chart(Box::new(chart)));
                }
            }
            _ => {
                if let Some(shape) = read_shape(&from_craft_el(child), at, cx.shape_outline_theme.as_ref()) {
                    let source = keeper.keep_part(child, &at, ReadObject::Shape(Box::new(shape.clone())));
                    out.push(GroupPart::Shape(Box::new(Shape { source, ..shape })));
                }
            }
        }
    }
    Ok(())
}
