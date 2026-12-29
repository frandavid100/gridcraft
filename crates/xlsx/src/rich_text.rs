//! Text with several fonts in one cell: the `<r>` runs of a string item (ISO/IEC 29500-1 §18.4.4).

use std::sync::Arc;

use gridcraft_model::{Font, RichText, TextRun};

use crate::styles::{font_xml, model_font};
use crate::xml::{self, El};

/// The runs of a shared string whose text is `text`.
pub(crate) fn read(si: &El, text: &Arc<str>, palette: &[u32]) -> Option<RichText> {
    if !si.kids("r").any(|r| r.child("rPr").is_some()) {
        return None;
    }
    let runs = si.children.iter().filter_map(|c| match c.name.as_str() {
        "t" => Some(run(&c.text, None, palette)),
        "r" => {
            let font = c.child("rPr").map(|p| craft_xlsx::Font::read(&crate::chart::to_craft_el(p)));
            Some(run(&c.kids("t").map(|t| t.text.as_str()).collect::<String>(), font.as_ref(), palette))
        }
        _ => None,
    });
    RichText::new(text.clone(), runs.collect())
}

/// The runs of an inline string whose text is `text`.
pub(crate) fn read_inline(item: &craft_xlsx::StringItem, text: &Arc<str>, palette: &[u32]) -> Option<RichText> {
    if !item.runs.iter().any(|r| r.font.is_some()) {
        return None;
    }
    let runs = item.runs.iter().map(|r| TextRun { len: length(&r.text), ..run("", r.font.as_ref(), palette) });
    RichText::new(text.clone(), runs.collect())
}

fn length(text: &str) -> u32 {
    u32::try_from(text.chars().count()).unwrap_or(u32::MAX)
}

fn run(text: &str, font: Option<&craft_xlsx::Font>, palette: &[u32]) -> TextRun {
    TextRun {
        len: length(&xml::decode_xstring(text)),
        font: font.map(|f| model_font(f, palette)),
        source: font.map(|f| {
            let mut f = f.clone();
            // The saved file may not have this palette, so a colour in it is saved as itself.
            if let Some(c) = &mut f.color
                && let craft_xlsx::ColorSource::Indexed(i) = c.source
                && let Some(rgb) = palette.get(i as usize)
            {
                c.source = craft_xlsx::ColorSource::Rgb(0xFF00_0000 | rgb);
            }
            let mut s = String::new();
            f.to_el("rPr", true).write_xml(&mut s);
            s.into()
        }),
    }
}

/// The runs as a string item holds them.
pub(crate) fn body(rich: &RichText) -> String {
    let mut s = String::new();
    for (text, run) in rich.spans() {
        s.push_str("<r>");
        match (&run.source, &run.font) {
            (Some(source), _) => s.push_str(source),
            (None, Some(font)) => s.push_str(&font_properties(font)),
            (None, None) => {}
        }
        s.push_str(&xml::t_el(text));
        s.push_str("</r>");
    }
    s
}

fn font_properties(f: &Font) -> String {
    let font = font_xml(f, None, f.minor);
    let inner = font.trim_start_matches("<font>").trim_end_matches("</font>").replacen("<name ", "<rFont ", 1);
    format!("<rPr>{inner}</rPr>")
}
