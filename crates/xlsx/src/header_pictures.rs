//! The pictures of headers and footers (`&G`), for painters: they are kept as they came, in a VML
//! drawing of their own.

use gridcraft_model::{HfPage, Image, Preserved, PreservedPart, PreservedRel, Sheet};

use crate::xml::El;

/// A picture that `&G` stands for in one section of the headers or footers of a sheet.
#[derive(Clone, Debug, PartialEq)]
pub struct HeaderPicture {
    pub footer: bool,
    pub page: HfPage,
    /// 0, 1 or 2: the left, centre or right section.
    pub section: usize,
    /// In points.
    pub width: f32,
    pub height: f32,
    pub image: Image,
}

fn same(a: &str, b: &str) -> bool {
    a.trim_start_matches('/').eq_ignore_ascii_case(b.trim_start_matches('/'))
}

fn target<'a>(p: &'a Preserved, rels: &[PreservedRel], id: &str) -> Option<&'a PreservedPart> {
    let rel = rels.iter().find(|r| r.id == id && !r.external)?;
    p.parts.iter().find(|part| same(&part.name, &rel.target))
}

/// The pictures of the headers and footers of `sheet`.
pub fn header_pictures(sheet: &Sheet) -> Vec<HeaderPicture> {
    let Some(p) = sheet.preserved.as_deref() else { return vec![] };
    let vml = p.elements.iter().find(|e| e.slot == "legacyDrawingHF").and_then(|e| {
        let id = e.xml.split_once("r:id=\"")?.1.split('"').next()?;
        target(p, &p.rels, id)
    });
    let Some(vml) = vml else { return vec![] };
    let Ok(root) = crate::xml::parse(&vml.data) else { return vec![] };
    root.kids("shape").filter_map(|shape| picture(p, vml, shape)).collect()
}

/// The picture of a shape whose id says where it goes: `LH`, `CF`, `RHEVEN`, `CHFIRST`.
fn picture(p: &Preserved, vml: &PreservedPart, shape: &El) -> Option<HeaderPicture> {
    let id = shape.attr("id")?;
    let mut place = id.chars();
    let section = match place.next()? {
        'L' => 0,
        'C' => 1,
        'R' => 2,
        _ => return None,
    };
    let footer = match place.next()? {
        'H' => false,
        'F' => true,
        _ => return None,
    };
    let page = match place.as_str() {
        "" => HfPage::Odd,
        "EVEN" => HfPage::Even,
        "FIRST" => HfPage::First,
        _ => return None,
    };
    let style = shape.attr("style")?;
    let length = |name: &str| {
        let value = style.split(';').filter_map(|s| s.split_once(':')).find(|(n, _)| n.trim() == name)?.1.trim();
        let digits = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let unit = match value.get(digits.len()..)? {
            "pt" => 1.0,
            "in" => 72.0,
            "cm" => 72.0 / 2.54,
            "mm" => 72.0 / 25.4,
            "px" | "" => 0.75,
            _ => return None,
        };
        digits.parse::<f32>().ok().map(|v| v * unit).filter(|v| v.is_finite() && *v > 0.0)
    };
    let (width, height) = (length("width")?, length("height")?);
    let part = target(p, &vml.rels, shape.child("imagedata")?.attr("relid")?)?;
    let image = Image {
        id: 0,
        anchor: Default::default(),
        mime: crate::drawing::mime_for(&part.name).to_string(),
        data: std::sync::Arc::new(part.data.to_vec()),
        alt: String::new(),
        source: Default::default(),
    };
    Some(HeaderPicture { footer, page, section, width, height, image })
}
