//! Shapes and pictures kept as their file had them ([`gridcraft_model::PreservedObject`]): cut
//! out when the drawing is read, and written back with what the user changed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use craft_xlsx::Anchor as CraftAnchor;
use craft_xml::{El, Node};
use gridcraft_model::{Anchor, Image, ObjectSource, PreservedObject, PreservedRel, ReadObject, Shape, ShapeFormat, ShapeKind, Theme};

use super::{parse_craft_fragment, srgb, write_plain_shape};
use crate::passthrough::GROUP_TIES;
use crate::tables::EMU_PER_PX;

/// Most XML kept for the objects of one drawing; those past it are written from the model.
const MAX_KEPT: usize = 64 * 1024 * 1024;

pub(super) const FILLS: [&str; 6] = ["a:noFill", "a:solidFill", "a:gradFill", "a:blipFill", "a:pattFill", "a:grpFill"];

/// How a picture of another format shows.
#[derive(Default)]
pub struct Looks<'a> {
    /// What is cut from its left, top, right and bottom, in thousandths of a percent.
    pub crop: [i64; 4],
    /// The attributes of its `a:xfrm` that turn it.
    pub turns: Vec<(&'static str, String)>,
    /// Children of its `a:blip`.
    pub tones: String,
    /// Its `a:ln`.
    pub line: String,
    pub link: Option<&'a PreservedRel>,
}

impl Looks<'_> {
    pub fn is_plain(&self) -> bool {
        self.crop == [0; 4]
            && self.turns.is_empty()
            && self.tones.is_empty()
            && (self.line.is_empty() || self.line.contains("noFill"))
            && self.link.is_none()
    }
}

/// The elements `xml` has one after another.
fn fragments(xml: &str) -> Vec<Node> {
    if xml.is_empty() {
        return vec![];
    }
    parse_craft_fragment(&format!("<a:x>{xml}</a:x>")).map(|e| e.children).unwrap_or_default()
}

/// Keeps the objects of one drawing part.
pub struct Keeper {
    rels: HashMap<String, PreservedRel>,
    left: usize,
}

impl Keeper {
    pub fn new(rels: Vec<PreservedRel>) -> Keeper {
        Keeper { rels: rels.into_iter().map(|r| (r.id.clone(), r)).collect(), left: MAX_KEPT }
    }

    /// The object of `anchor`, read as `read`. Nothing when it depends on a part of the package.
    pub fn keep(&mut self, anchor: &CraftAnchor, placed: &Anchor, read: ReadObject) -> ObjectSource {
        ObjectSource(self.object(anchor, placed, read).map(Arc::new))
    }

    /// The same for an object of a group.
    pub fn keep_part(&mut self, object: &El, placed: &Anchor, read: ReadObject) -> ObjectSource {
        ObjectSource(self.keep_object(object, None, placed, read).map(Arc::new))
    }

    /// What keeps the looks of `image`, which has them nowhere else, and its size in pixels before it
    /// is turned.
    pub fn framed(image: &Image, looks: &Looks<'_>, size: (f64, f64)) -> ObjectSource {
        let at = craft_xlsx::Placement::OneCell { from: Default::default(), cx: 0, cy: 0 };
        let mut object = CraftAnchor::picture(at, 1, "Picture", &image.alt, "").object;
        let emu = |v: f64| (v * EMU_PER_PX).round() as i64;
        if let Some(xfrm) = object.child_mut("xdr:spPr").and_then(|sp| sp.child_mut("a:xfrm")) {
            for (name, value) in &looks.turns {
                xfrm.set_attr(name, value);
            }
            if let Some(ext) = xfrm.child_mut("a:ext") {
                ext.set_attr("cx", emu(size.0));
                ext.set_attr("cy", emu(size.1));
            }
        }
        if let Some(blip) = blip_mut(&mut object) {
            blip.remove_attr("r:embed");
            blip.children.extend(fragments(&looks.tones));
        }
        if let Some(sp) = object.child_mut("xdr:spPr") {
            sp.children.extend(fragments(&looks.line));
        }
        if let Some((link, own)) = looks.link.zip(properties_mut(&mut object)) {
            own.children.extend(fragments(&format!("<a:hlinkClick r:id=\"{}\"/>", link.id)));
        }
        if let Some(fill) = object.child_mut("xdr:blipFill") {
            let mut rect = El::new("a:srcRect");
            for (side, cut) in ["l", "t", "r", "b"].into_iter().zip(looks.crop).filter(|(_, cut)| *cut != 0) {
                rect.set_attr(side, cut);
            }
            let after = fill.children.iter().position(|n| matches!(n, Node::El(e) if e.name == "a:blip")).map_or(0, |i| i + 1);
            fill.children.insert(after, Node::El(rect));
        }
        let read = ReadObject::Picture { data: image.data.clone(), alt: image.alt.clone() };
        let size = (image.anchor.width, image.anchor.height);
        ObjectSource(Some(Arc::new(PreservedObject {
            xml: object.to_xml(),
            client_data: None,
            links: looks.link.cloned().into_iter().collect(),
            size,
            read,
        })))
    }

    /// What keeps a shape whose DrawingML was made from another format: see [`super::shape_of`].
    pub fn made(xml: &str, shape: &Shape, link: Option<&PreservedRel>) -> ObjectSource {
        let size = (shape.anchor.width, shape.anchor.height);
        let read = ReadObject::Shape(Box::new(shape.clone()));
        ObjectSource(Some(Arc::new(PreservedObject { xml: xml.into(), client_data: None, links: link.cloned().into_iter().collect(), size, read })))
    }

    fn object(&mut self, anchor: &CraftAnchor, placed: &Anchor, read: ReadObject) -> Option<PreservedObject> {
        self.keep_object(&anchor.object, anchor.client_data.as_ref(), placed, read)
    }

    fn keep_object(&mut self, object: &El, client_data: Option<&El>, placed: &Anchor, read: ReadObject) -> Option<PreservedObject> {
        if object.descendants().any(|e| GROUP_TIES.contains(&e.local())) {
            return None;
        }
        let mut object = object.clone();
        // The cell whose text a shape shows moves with edits this copy doesn't see.
        if object.attr("textlink").is_some() {
            object.set_attr("textlink", "");
        }
        if let Some(blip) = blip_mut(&mut object) {
            // The model holds the picture; the drawing (SVG) it may also have is another part.
            blip.remove_attr("r:embed");
            blip.children.retain(|n| !matches!(n, Node::El(e) if e.name == "a:extLst"));
        }
        let mut links = Vec::new();
        for id in object.descendants().flat_map(rel_ids) {
            let rel = self.rels.get(id)?;
            if !rel.external && !rel.target.starts_with('#') {
                return None;
            }
            if !links.iter().any(|l: &PreservedRel| l.id == rel.id) {
                links.push(rel.clone());
            }
        }
        let xml = object.to_xml();
        self.left = self.left.checked_sub(xml.len())?;
        Some(PreservedObject { xml, client_data: client_data.map(El::to_xml), links, size: (placed.width, placed.height), read })
    }
}

/// An object that is not shown.
pub enum Hidden {
    /// Stands for a form control in newer versions; the control itself is kept with the sheet.
    Control,
    Object,
}

/// Whether the file hides a shape or picture (`xdr:cNvPr hidden`).
pub fn hidden(object: &El) -> Option<Hidden> {
    if !matches!(object.name.as_str(), "xdr:sp" | "xdr:cxnSp" | "xdr:pic") {
        return None;
    }
    let own = object.elements().find_map(|e| e.child("xdr:cNvPr")).filter(|own| own.flag("hidden", false))?;
    Some(if own.descendants().any(|e| e.local() == "compatExt") { Hidden::Control } else { Hidden::Object })
}

/// Whether the object is a picture of the camera tool: it shows some cells, as they are now.
pub fn is_camera(object: &El) -> bool {
    object.name == "xdr:pic" && object.descendants().any(|e| e.name == "a14:cameraTool")
}

/// The alternative that keeps `anchor` for the versions that know what it has (`a14`).
pub fn for_newer(anchor: &CraftAnchor) -> El {
    let mut choice = El::new("mc:Choice");
    choice.set_attr("Requires", "a14");
    choice.push(anchor.to_el());
    let mut alternatives = El::new("mc:AlternateContent");
    alternatives.push(choice);
    alternatives.push(El::new("mc:Fallback"));
    alternatives
}

fn rel_ids(e: &El) -> impl Iterator<Item = &str> {
    e.attrs.iter().filter(|(k, v)| k.starts_with("r:") && !v.is_empty()).map(|(_, v)| v.as_str())
}

fn blip_mut(object: &mut El) -> Option<&mut El> {
    if object.name == "xdr:pic" { object.child_mut("xdr:blipFill")?.child_mut("a:blip") } else { None }
}

fn properties_mut(object: &mut El) -> Option<&mut El> {
    let own = object.children.iter_mut().find_map(|n| match n {
        Node::El(e) if matches!(e.name.as_str(), "xdr:nvSpPr" | "xdr:nvCxnSpPr" | "xdr:nvPicPr") => Some(e),
        _ => None,
    })?;
    own.child_mut("xdr:cNvPr")
}

/// An object to write from its [`PreservedObject`], with the ids its links have now.
pub struct Kept<'a> {
    from: &'a PreservedObject,
    object: El,
}

impl<'a> Kept<'a> {
    /// `rels` gives the new ids of `from.links`.
    fn new(source: &'a ObjectSource, rels: &mut crate::write::Rels) -> Option<Kept<'a>> {
        let from = source.0.as_deref()?;
        let mut object = parse_craft_fragment(&from.xml)?;
        let ids = crate::passthrough::attach_links(rels, &from.links);
        renumber(&mut object, &ids);
        Some(Kept { from, object })
    }

    pub fn shape(sh: &'a Shape, rels: &mut crate::write::Rels) -> Option<Kept<'a>> {
        match &sh.source.0.as_deref()?.read {
            ReadObject::Shape(read) if read.kind == sh.kind => Kept::new(&sh.source, rels),
            _ => None,
        }
    }

    pub fn picture(img: &'a Image, rels: &mut crate::write::Rels) -> Option<Kept<'a>> {
        match &img.source.0.as_deref()?.read {
            ReadObject::Picture { data, .. } if Arc::ptr_eq(data, &img.data) || data == &img.data => Kept::new(&img.source, rels),
            _ => None,
        }
    }

    /// The ids of the object and of those a connector joins. Copies have the same.
    pub fn ids(&self) -> Vec<usize> {
        let named = self.object.descendants().filter(|e| matches!(e.local(), "cNvPr" | "stCxn" | "endCxn"));
        named.filter_map(|e| e.attr("id")?.trim().parse().ok()).collect()
    }

    /// The object's own id, unless another object in `used` has it.
    pub fn take_id(&mut self, used: &mut HashSet<usize>) -> Option<usize> {
        let id = properties_mut(&mut self.object)?.attr("id")?.trim().parse().ok()?;
        used.insert(id).then_some(id)
    }

    pub fn shape_anchor(mut self, sh: &Shape, id: usize, theme: &Theme) -> (El, Option<El>) {
        self.place(&sh.anchor, Some(sh.rotation), id);
        if let ReadObject::Shape(read) = &self.from.read {
            restyle(&mut self.object, read, sh, theme);
        }
        self.finish()
    }

    pub fn picture_anchor(mut self, img: &Image, rid: &str, id: usize) -> (El, Option<El>) {
        self.place(&img.anchor, None, id);
        if let Some(blip) = blip_mut(&mut self.object) {
            blip.set_attr("r:embed", rid);
        }
        let unchanged = matches!(&self.from.read, ReadObject::Picture { alt, .. } if *alt == img.alt);
        if !unchanged && let Some(own) = properties_mut(&mut self.object) {
            own.set_attr("descr", &img.alt);
        }
        self.finish()
    }

    fn finish(self) -> (El, Option<El>) {
        (self.object, self.from.client_data.as_deref().and_then(parse_craft_fragment))
    }

    fn place(&mut self, anchor: &Anchor, rotation: Option<f32>, id: usize) {
        if let Some(own) = properties_mut(&mut self.object) {
            own.set_attr("id", id);
        }
        let read_rotation = if let ReadObject::Shape(read) = &self.from.read { read.rotation } else { 0.0 };
        resize(&mut self.object, self.from.size, read_rotation, anchor, rotation);
    }
}

/// Gives `object`, read with `size` and `read_rotation`, those it has now.
pub(super) fn resize(object: &mut El, (width, height): (f32, f32), read_rotation: f32, anchor: &Anchor, rotation: Option<f32>) {
    let Some(xfrm) = object.child_mut("xdr:spPr").and_then(|sp| sp.child_mut("a:xfrm")) else { return };
    if (width - anchor.width).abs() > 0.5 || (height - anchor.height).abs() > 0.5 {
        let emu = |v: f32| (f64::from(v.max(0.0)) * EMU_PER_PX).round() as i64;
        let on_its_side = super::figure::on_its_side(xfrm, (width, height));
        let (width, height) = if on_its_side { (anchor.height, anchor.width) } else { (anchor.width, anchor.height) };
        if let Some(ext) = xfrm.child_mut("a:ext") {
            ext.set_attr("cx", emu(width));
            ext.set_attr("cy", emu(height));
        }
    }
    if let Some(rotation) = rotation.filter(|r| *r != read_rotation) {
        xfrm.set_attr("rot", (f64::from(rotation.rem_euclid(360.0)) * 60000.0).round() as i64);
    }
}

fn renumber(e: &mut El, ids: &HashMap<String, String>) {
    for (_, v) in e.attrs.iter_mut().filter(|(k, _)| k.starts_with("r:")) {
        if let Some(new) = ids.get(v) {
            v.clone_from(new);
        }
    }
    e.elements_mut().for_each(|c| renumber(c, ids));
}

/// The text part of a format.
fn text_format(f: &ShapeFormat) -> ShapeFormat {
    ShapeFormat { no_fill: false, no_line: false, line_width_pt: None, ..f.clone() }
}

/// Changes in `object` what `sh` has different from `read`, taking it from the shape as the
/// writer makes it from the model.
pub(super) fn restyle(object: &mut El, read: &Shape, sh: &Shape, theme: &Theme) {
    let fill = read.fill != sh.fill || read.format.no_fill != sh.format.no_fill;
    let color = read.line != sh.line || read.format.no_line != sh.format.no_line;
    let line = color || read.format.line_width_pt != sh.format.line_width_pt;
    let text = read.text != sh.text || text_format(&read.format) != text_format(&sh.format);
    if !(fill || line || text) {
        return;
    }
    let mut made = String::new();
    write_plain_shape(&mut made, sh, 1, theme);
    let Some(made) = parse_craft_fragment(&made) else { return };
    let made_sp = made.child("xdr:spPr");
    if let Some(sp) = object.child_mut("xdr:spPr") {
        if fill {
            let new = made_sp.and_then(|sp| sp.elements().find(|e| FILLS.contains(&e.name.as_str())));
            replace(sp, &FILLS, new.cloned(), &["a:xfrm", "a:custGeom", "a:prstGeom"]);
        }
        if line {
            restroke(sp, sh, color, theme);
        }
    }
    if text && object.name == "xdr:sp" {
        let mut new = made.child("xdr:txBody").cloned();
        // The margins, wrapping and direction the text had.
        if let (Some(new), Some(old)) = (&mut new, object.child("xdr:txBody").and_then(|t| t.child("a:bodyPr"))) {
            let anchor = new.child("a:bodyPr").and_then(|b| b.attr("anchor")).map(str::to_string);
            if let Some(body) = new.child_mut("a:bodyPr").filter(|_| sh.kind != ShapeKind::WordArt) {
                *body = old.clone();
                match anchor {
                    Some(anchor) => body.set_attr("anchor", anchor),
                    None => drop(body.remove_attr("anchor")),
                }
            }
        }
        replace(object, &["xdr:txBody"], new, &["xdr:nvSpPr", "xdr:spPr", "xdr:style"]);
    }
}

/// The outline of `sh` in the shape properties `sp`: its color, when that changed, and its width.
fn restroke(sp: &mut El, sh: &Shape, color: bool, theme: &Theme) {
    let mut before = vec!["a:xfrm", "a:custGeom", "a:prstGeom"];
    before.extend(FILLS);
    let mut ln = sp.child("a:ln").cloned().unwrap_or_else(|| El::new("a:ln"));
    if let Some(width) = sh.format.stroke_width_pt() {
        ln.set_attr("w", craft_drawingml::pt_to_emu(width));
    }
    if color {
        let new = if sh.format.no_line {
            Some(El::new("a:noFill"))
        } else {
            srgb(&sh.line, theme).and_then(|c| parse_craft_fragment(&format!("<a:solidFill>{c}</a:solidFill>")))
        };
        replace(&mut ln, &FILLS, new, &[]);
    }
    replace(sp, &["a:ln"], Some(ln), &before);
}

/// Puts `new` in place of the children of `parent` named in `names`, after the last of `before`.
pub(super) fn replace(parent: &mut El, names: &[&str], new: Option<El>, before: &[&str]) {
    parent.children.retain(|n| !matches!(n, Node::El(e) if names.contains(&e.name.as_str())));
    if let Some(new) = new {
        let at = parent.children.iter().rposition(|n| matches!(n, Node::El(e) if before.contains(&e.name.as_str()))).map_or(0, |i| i + 1);
        parent.children.insert(at, Node::El(new));
    }
}
