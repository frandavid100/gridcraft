//! The shapes drawn inside of a chart (`c:userShapes`): text boxes, arrows and pictures that go
//! with it, placed in parts of its size. The part that has them is kept whole with the chart.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use craft_xml::El;
use gridcraft_model::{Anchor, Chart, GroupPart, Image, PreservedChart, PreservedPart, ReadObject, Shape, Sheet};

use super::group::{MAX_DEPTH, Space, pair, place_of};
use super::source::{Keeper, hidden};
use super::{UNKNOWN_MIME, from_craft_el, image_ext, mime_for, read_shape};
use crate::package::normalize;
use crate::tables::EMU_PER_PX;

/// Most charts whose shapes are remembered between paints.
const MAX_CACHED: usize = 256;
/// Most shapes of a chart.
const MAX_SHAPES: usize = 5_000;

type Key = (*const u8, [u32; 2]);
type Cached = HashMap<Key, (Weak<[u8]>, Rc<Vec<GroupPart>>)>;

thread_local! {
    static SHAPES: RefCell<Cached> = RefCell::new(HashMap::new());
}

/// The shapes inside of `chart`, one of `sheet`, in the order to paint them over it. Their anchors
/// say where they are from its left top corner. They stay while the chart is as its file has it.
pub fn chart_shapes(sheet: &Sheet, chart: &Chart) -> Rc<Vec<GroupPart>> {
    let kept = sheet.preserved.as_deref().and_then(|p| p.charts.iter().find(|k| k.id == chart.id));
    match kept {
        Some(kept) if crate::passthrough::unplaced(chart) == kept.chart => shapes_of(kept, (chart.anchor.width, chart.anchor.height)),
        _ => Rc::default(),
    }
}

fn shapes_of(kept: &PreservedChart, (w, h): (f32, f32)) -> Rc<Vec<GroupPart>> {
    let part = |name: &str| kept.parts.iter().find(|p| normalize(&p.name) == normalize(name));
    let shapes = part(&kept.part).and_then(|c| c.rels.iter().find(|r| r.rel_type.ends_with("/chartUserShapes") && !r.external));
    let Some(from) = shapes.and_then(|r| part(&r.target)) else { return Rc::default() };
    let key = (Arc::as_ptr(&from.data).cast::<u8>(), [w.to_bits(), h.to_bits()]);
    SHAPES.with(|cache| {
        if let Some((alive, made)) = cache.borrow().get(&key)
            && alive.strong_count() > 0
        {
            return made.clone();
        }
        let made = Rc::new(read(kept, from, (w, h)));
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED {
            cache.clear();
        }
        cache.insert(key, (Arc::downgrade(&from.data), made.clone()));
        made
    })
}

struct Reader<'a> {
    kept: &'a PreservedChart,
    from: &'a PreservedPart,
    keeper: Keeper,
    out: Vec<GroupPart>,
}

fn read(kept: &PreservedChart, from: &PreservedPart, (w, h): (f32, f32)) -> Vec<GroupPart> {
    let Ok(mut root) = super::parse(&from.data) else { return vec![] };
    as_sheet_objects(&mut root);
    let mut r = Reader { kept, from, keeper: Keeper::new(from.rels.clone()), out: vec![] };
    let (w, h) = (f64::from(w) * EMU_PER_PX, f64::from(h) * EMU_PER_PX);
    for anchor in root.elements() {
        let marker = |tag: &str| {
            let m = anchor.child(tag)?;
            let part = |name: &str| m.child(name)?.text().trim().parse::<f64>().ok().filter(|v| v.is_finite());
            Some([part("xdr:x")? * w, part("xdr:y")? * h])
        };
        let Some([x, y]) = marker("xdr:from") else { continue };
        let size = match marker("xdr:to") {
            Some([right, bottom]) => Some([right - x, bottom - y]),
            None => pair(anchor, "xdr:ext", ["cx", "cy"]),
        };
        let Some([cx, cy]) = size else { continue };
        for object in anchor.elements() {
            r.object(object, [x, y, cx.max(0.0), cy.max(0.0)], 0);
        }
    }
    r.out
}

/// The names of a chart's drawing (`cdr:sp`) as those of a sheet's.
fn as_sheet_objects(e: &mut El) {
    if let Some(local) = e.name.strip_prefix("?:").or_else(|| e.name.strip_prefix("cdr:")) {
        e.name = format!("xdr:{local}").into();
    }
    e.elements_mut().for_each(as_sheet_objects);
}

impl Reader<'_> {
    fn object(&mut self, e: &El, at: [f64; 4], depth: usize) {
        if self.out.len() >= MAX_SHAPES || hidden(e).is_some() {
            return;
        }
        let [x, y, width, height] = at.map(|v| (v / EMU_PER_PX) as f32);
        let anchor = Anchor { dx: x, dy: y, width, height, ..Anchor::default() };
        match e.name.as_str() {
            "xdr:grpSp" if depth < MAX_DEPTH => self.group(e, at, depth),
            "xdr:pic" => self.picture(e, anchor),
            "xdr:sp" | "xdr:cxnSp" => {
                if let Some(shape) = read_shape(&from_craft_el(e), anchor, None) {
                    let source = self.keeper.keep_part(e, &anchor, ReadObject::Shape(Box::new(shape.clone())));
                    self.out.push(GroupPart::Shape(Box::new(Shape { source, ..shape })));
                }
            }
            _ => {}
        }
    }

    fn group(&mut self, group: &El, to: [f64; 4], depth: usize) {
        let xfrm = group.child("xdr:grpSpPr").and_then(|p| p.child("a:xfrm"));
        let inner = xfrm.and_then(|x| Some((pair(x, "a:chOff", ["x", "y"])?, pair(x, "a:chExt", ["cx", "cy"])?)));
        let Some(from) = inner.map(|([x, y], [w, h])| [x, y, w, h]).or_else(|| xfrm.and_then(place_of)) else { return };
        let space = Space { from, to };
        for child in group.elements() {
            let holder = if child.name == "xdr:grpSp" { "xdr:grpSpPr" } else { "xdr:spPr" };
            if let Some(place) = child.child(holder).and_then(|p| p.child("a:xfrm")).and_then(place_of) {
                self.object(child, space.place(place), depth + 1);
            }
        }
    }

    fn picture(&mut self, e: &El, anchor: Anchor) {
        let id = e.child("xdr:blipFill").and_then(|f| f.child("a:blip")).and_then(|b| b.attr("r:embed"));
        let target = self.from.rels.iter().find(|r| Some(r.id.as_str()) == id && !r.external);
        let Some(part) = target.and_then(|t| self.kept.parts.iter().find(|p| normalize(&p.name) == normalize(&t.target))) else { return };
        let data = Arc::new(part.data.to_vec());
        let mime = match mime_for(&part.name) {
            UNKNOWN_MIME => mime_for(&format!("x.{}", image_ext(UNKNOWN_MIME, &data))),
            known => known,
        };
        let source = self.keeper.keep_part(e, &anchor, ReadObject::Picture { data: data.clone(), alt: String::new() });
        self.out.push(GroupPart::Image(Box::new(Image { id: 0, anchor, data, mime: mime.to_string(), alt: String::new(), source })));
    }
}
