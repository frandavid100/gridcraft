//! What is shown of the objects that are kept with a sheet and not read into the model: embedded
//! objects (OLE), ActiveX controls and the form controls [`crate::controls`] leaves out. The first
//! two have a picture of how they look, from the application that made them. The others give what
//! they show, for the engine to draw them (its `control_look`).

use std::collections::HashSet;
use std::sync::Arc;

use gridcraft_model::{
    Color, GroupPart, Image, KeptControl, KeptControlKind, KeptObject, Preserved, PreservedPart, PreservedRel, ShapeTextAlign, Sheet, Workbook,
};

use crate::controls::{all_text, anchor_from_markers, controls_in, number_of, object_type_of, shape_number, vml_anchor};
use crate::drawing::{UNKNOWN_MIME, image_ext, mime_for};
use crate::xml::{El, parse};

/// The most objects shown on one sheet.
const MAX_SHOWN: usize = 10_000;

/// Adds to [`Sheet::kept_objects`] the controls and embedded objects each sheet keeps.
pub(crate) fn show(wb: &mut Workbook) {
    for i in 0..wb.sheets.len() {
        let Some(sheet) = wb.sheet(i) else { continue };
        let Some(kept) = sheet.preserved.clone().filter(|p| p.vml.is_some()) else { continue };
        let objects = shown(&kept, sheet);
        if !objects.is_empty()
            && let Some(sheet) = wb.sheet_mut(i)
        {
            sheet.kept_objects.extend(objects);
        }
    }
}

fn shown(kept: &Preserved, sheet: &Sheet) -> Vec<KeptObject> {
    let Some(drawing) = kept.vml.as_ref() else { return vec![] };
    let vml = parse(&drawing.data).unwrap_or_default();
    let shapes: Vec<&El> = vml.kids("shape").collect();
    let mut listed = HashSet::new();
    let mut out = vec![];
    let entries: Vec<El> =
        kept.elements.iter().filter(|e| e.slot == "controls" || e.slot == "oleObjects").filter_map(|e| parse(e.xml.as_bytes()).ok()).collect();
    for entry in entries.iter().flat_map(objects_in) {
        let Some(number) = entry.attr("shapeId").and_then(shape_number) else { continue };
        listed.insert(number);
        let shape = shapes.iter().copied().find(|s| number_of(s) == Some(number));
        let pr = entry.child("controlPr").or_else(|| entry.child("objectPr"));
        let part = |id: Option<&str>| part_of(kept, &kept.rels, id);
        let picture = part(pr.and_then(|p| p.attr("id"))).or_else(|| picture_of(kept, drawing, shape?));
        let props = part(entry.attr("id")).and_then(|p| parse(&p.data).ok()).filter(|e| e.name == "formControlPr");
        out.extend(object(sheet, pr, shape, picture, props.as_ref()));
        if out.len() >= MAX_SHOWN {
            return out;
        }
    }
    // Controls that are only in the drawing, as in the files of old versions.
    for shape in shapes.iter().copied().filter(|s| number_of(s).is_none_or(|n| !listed.contains(&n))).take(MAX_SHOWN - out.len()) {
        if object_type_of(shape).is_some_and(|t| kind_of(t).is_some()) {
            out.extend(object(sheet, None, Some(shape), None, None));
        }
    }
    out
}

/// The `<control>` or `<oleObject>` elements of a sheet's element.
fn objects_in(e: &El) -> Vec<&El> {
    let list = match e.name.as_str() {
        "AlternateContent" => {
            match e.child("Choice").or_else(|| e.child("Fallback")).and_then(|c| c.child("controls").or_else(|| c.child("oleObjects"))) {
                Some(list) => list,
                None => return vec![],
            }
        }
        _ => e,
    };
    if list.name == "controls" {
        return controls_in(list);
    }
    list.children
        .iter()
        .filter_map(|k| match k.name.as_str() {
            "oleObject" => Some(k),
            "AlternateContent" => {
                k.child("Choice").and_then(|c| c.child("oleObject")).or_else(|| k.child("Fallback").and_then(|c| c.child("oleObject")))
            }
            _ => None,
        })
        .collect()
}

fn part_of<'a>(kept: &'a Preserved, rels: &[PreservedRel], id: Option<&str>) -> Option<&'a PreservedPart> {
    let rel = rels.iter().find(|r| Some(r.id.as_str()) == id && !r.external)?;
    kept.parts.iter().find(|p| p.name.eq_ignore_ascii_case(&rel.target))
}

fn picture_of<'a>(kept: &'a Preserved, drawing: &PreservedPart, shape: &El) -> Option<&'a PreservedPart> {
    let data = shape.child("imagedata")?;
    part_of(kept, &drawing.rels, data.attr("relid").or_else(|| data.attr("id")))
}

fn kind_of(object_type: &str) -> Option<KeptControlKind> {
    Some(match object_type.to_ascii_lowercase().as_str() {
        "checkbox" => KeptControlKind::CheckBox,
        "radio" => KeptControlKind::Radio,
        "drop" => KeptControlKind::DropDown,
        "list" => KeptControlKind::List,
        "gbox" => KeptControlKind::GroupBox,
        "label" => KeptControlKind::Label,
        "edit" | "editbox" => KeptControlKind::Edit,
        _ => return None,
    })
}

fn object(sheet: &Sheet, pr: Option<&El>, shape: Option<&El>, picture: Option<&PreservedPart>, props: Option<&El>) -> Option<KeptObject> {
    let data = shape.and_then(|s| s.child("ClientData"));
    let hidden = shape.and_then(|s| s.attr("style")).is_some_and(|s| s.replace(' ', "").contains("visibility:hidden"));
    if hidden {
        return None;
    }
    let anchor = pr.and_then(|p| p.child("anchor")).and_then(|a| anchor_from_markers(a, sheet)).or_else(|| vml_anchor(shape?, sheet))?;
    let field = |name: &str| data.and_then(|d| d.child(name)).map(|e| e.text.trim());
    let off = |v: &str| v.eq_ignore_ascii_case("false") || v == "0";
    let print = pr.and_then(|p| p.attr_bool("print")).unwrap_or(!field("PrintObject").is_some_and(off));
    let kept = |parts, control| KeptObject { element: 0, anchor, read: anchor, parts, over: true, print, control, slicer: None };
    if let Some(picture) = picture {
        let data = Arc::new(picture.data.to_vec());
        let mime = match mime_for(&picture.name) {
            UNKNOWN_MIME => mime_for(&format!("x.{}", image_ext(UNKNOWN_MIME, &data))),
            known => known,
        };
        let alt = pr.and_then(|p| p.attr("altText")).unwrap_or("").to_string();
        let image = Image { id: 0, anchor, data, mime: mime.to_string(), alt, source: Default::default() };
        return Some(kept(vec![GroupPart::Image(Box::new(image))], None));
    }
    let kind = props.and_then(|p| p.attr("objectType")).and_then(kind_of).or_else(|| kind_of(object_type_of(shape?)?))?;
    let number = |name: &str, field_name: &str| {
        let text = props.and_then(|p| p.attr(name)).or_else(|| field(field_name));
        text.and_then(|t| t.parse::<u32>().ok()).unwrap_or(0).min(1_000_000)
    };
    let state = match (kind, props.and_then(|p| p.attr("checked"))) {
        (KeptControlKind::DropDown | KeptControlKind::List, _) => number("sel", "Sel"),
        (_, Some(checked)) => match checked.to_ascii_lowercase().as_str() {
            "checked" => 1,
            "mixed" => 2,
            _ => 0,
        },
        _ => number("", "Checked").min(2),
    };
    let reference = |name: &str, field_name: &str| {
        let text = props.and_then(|p| p.attr(name)).or_else(|| field(field_name))?.trim();
        (!text.is_empty() && text.len() <= 1_000).then(|| text.to_string())
    };
    let text_box = shape.and_then(|s| s.child("textbox"));
    let font = text_box.and_then(|t| first(t, "font", 0));
    let text = text_box.map(|t| all_text(t, 0)).unwrap_or_default();
    // Lines are broken by the XML too; its own breaks come as lines of their own.
    let lines: Vec<String> = text.split('\n').map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let align = text_box.and_then(|t| t.child("div")).and_then(|d| d.attr("style")).map(|s| s.replace(' ', "").to_ascii_lowercase());
    let control = KeptControl {
        kind,
        text: lines.join(" ").trim().chars().take(1_024).collect(),
        font: font.and_then(|f| f.attr("face")).map(str::to_string),
        // In twentieths of a point.
        size: font.and_then(|f| f.attr_f64("size")).map_or(8.0, |v| (v / 20.0).clamp(1.0, 409.0) as f32),
        color: font.and_then(|f| f.attr("color")).and_then(|c| u32::from_str_radix(c.strip_prefix('#')?, 16).ok()).map(Color::Rgb),
        align: match align {
            Some(a) if a.contains("text-align:center") => ShapeTextAlign::Center,
            Some(a) if a.contains("text-align:right") => ShapeTextAlign::Right,
            _ => ShapeTextAlign::Left,
        },
        link: reference("fmlaLink", "FmlaLink"),
        items: reference("fmlaRange", "FmlaRange"),
        state,
        top: number("val", "Val"),
        first: props.is_some_and(|p| p.flag("firstButton", false)) || data.is_some_and(|d| d.child("FirstButton").is_some()),
    };
    Some(kept(vec![], Some(Box::new(control))))
}

fn first<'a>(e: &'a El, name: &str, depth: usize) -> Option<&'a El> {
    if depth > 16 {
        return None;
    }
    e.children.iter().find_map(|k| if k.name == name { Some(k) } else { first(k, name, depth + 1) })
}

/// The objects of a sheet with this VML drawing, element and picture, which has the id `rId1`.
#[cfg(test)]
pub(crate) fn shown_in(vml: &str, element: &str, (picture, data): (&str, &[u8])) -> Vec<KeptObject> {
    let rel = PreservedRel { id: "rId1".into(), target: picture.into(), ..Default::default() };
    let drawing = PreservedPart { data: Arc::from(vml.as_bytes()), rels: vec![rel], ..Default::default() };
    let kept = Preserved {
        vml: Some(drawing),
        parts: vec![PreservedPart { name: picture.into(), data: Arc::from(data), ..Default::default() }],
        elements: vec![gridcraft_model::PreservedXml { slot: "oleObjects".into(), xml: element.into() }],
        ..Default::default()
    };
    shown(&kept, &Sheet::new("Sheet1"))
}
