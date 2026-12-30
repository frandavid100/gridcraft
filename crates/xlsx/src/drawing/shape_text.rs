//! The text of a shape as its file has it: paragraphs with their own alignment, spacing and
//! bullets, and runs with their own font, size and color. For painters: the model holds the plain
//! text and the look of its start.

use std::cell::RefCell;
use std::rc::Rc;

use craft_xml::El;
use gridcraft_model::{Color, ObjectSource, PreservedObject, ReadObject, Shape, ShapeTextAlign, ShapeTextAnchor};

use super::figure::{Cached, cached};
use super::parse_craft_fragment;
use crate::tables::EMU_PER_PX;

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeText {
    /// Room between the shape's text box and its text: left, top, right and bottom as the text is
    /// read, in pixels.
    pub insets: [f32; 4],
    /// Degrees clockwise the text turns about the centre of its box, besides the shape's rotation.
    pub turn: f32,
    /// The box is on its side for the text: its lines are as long as the box is high.
    pub sideways: bool,
    pub anchor: ShapeTextAnchor,
    /// Lines break at the width of the box.
    pub wrap: bool,
    pub paragraphs: Vec<ShapeParagraph>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeParagraph {
    pub align: ShapeTextAlign,
    pub rtl: bool,
    /// Left margin of the lines, and what the first one adds to it (often negative, where the
    /// bullet goes), in pixels.
    pub margin: f32,
    pub indent: f32,
    /// The bullet or number, drawn as a run at the start of the first line.
    pub bullet: Option<ShapeRun>,
    /// Space before and after, in points.
    pub before: f32,
    pub after: f32,
    pub spacing: LineSpacing,
    /// `\n` in a run is a line break, and a letter of a font of symbols is the one it draws. An empty paragraph holds one empty run, with its size.
    pub runs: Vec<ShapeRun>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineSpacing {
    /// Of the height of a line.
    Times(f32),
    Points(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeRun {
    pub text: String,
    /// Points.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// How far above the baseline it stands, as a part of its size: negative below it.
    pub rise: f32,
    pub color: Option<Color>,
    pub font: ShapeFont,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapeFont {
    /// The theme's fonts for text and for headings.
    Minor,
    Major,
    Named(String),
}

/// Most levels of paragraphs in a text body.
const LEVELS: usize = 9;

thread_local! {
    static TEXTS: Cached<Rc<ShapeText>> = RefCell::default();
}

/// The text of `shape` as its file has it. `None` for a shape that isn't from a file, or whose text
/// or look has changed since: the model says all.
pub fn shape_text(shape: &Shape) -> Option<Rc<ShapeText>> {
    let ObjectSource(Some(from)) = &shape.source else { return None };
    let ReadObject::Shape(read) = &from.read else { return None };
    if shape.text.is_empty() || read.kind != shape.kind || read.text != shape.text {
        return None;
    }
    let look = |s: &Shape| {
        let f = &s.format;
        (f.font_size, f.bold, f.italic, f.font.clone(), f.text_color, f.align, f.anchor, f.rtl)
    };
    if look(read) != look(shape) || shape.format.text_outline.is_some() || shape.format.text_shadow.is_some() {
        return None;
    }
    TEXTS.with(|t| cached(t, from, [shape.rotation, 0.0, 0.0], || build(from, shape).map(Rc::new)))
}

fn build(from: &PreservedObject, shape: &Shape) -> Option<ShapeText> {
    let object = parse_craft_fragment(&from.xml)?;
    let body = object.child("xdr:txBody")?;
    let pr = body.child("a:bodyPr");
    let inset = |name: &str, or: f64| pr.and_then(|p| p.attr_f64(name)).unwrap_or(or).clamp(0.0, 1e8) as f32 / EMU_PER_PX as f32;
    let [l, t, r, b] = [inset("lIns", 91440.0), inset("tIns", 45720.0), inset("rIns", 91440.0), inset("bIns", 45720.0)];
    let (insets, quarter) = match pr.and_then(|p| p.attr("vert")) {
        Some("vert" | "eaVert" | "mongolianVert") => ([t, r, b, l], 90.0),
        Some("vert270") => ([b, l, t, r], 270.0),
        _ => ([l, t, r, b], 0.0),
    };
    let own = pr.and_then(|p| p.attr_f64("rot")).map_or(0.0, |r| (r / 60_000.0) as f32);
    // It can stay level when the shape turns.
    let level = pr.is_some_and(|p| matches!(p.attr("upright"), Some("1" | "true")));
    let turn = quarter + own - if level { shape.rotation } else { 0.0 };
    // Text made smaller to fit in its shape.
    let shrunk = pr.and_then(|p| p.child("a:normAutofit"));
    let percent = |name: &str| shrunk.and_then(|n| n.attr(name)).and_then(percent);
    let (scale, tighter) = (percent("fontScale").unwrap_or(1.0), percent("lnSpcReduction").unwrap_or(0.0));
    let list = body.child("a:lstStyle");
    let base = Base { color: shape.format.text_color, scale, tighter };
    let mut numbers = [0u32; LEVELS];
    let mut paragraphs: Vec<_> = body.children("a:p").map(|p| paragraph(p, list, &base, &mut numbers)).collect();
    let text = paragraphs.iter().map(|p| p.runs.iter().map(|r| r.text.as_str()).collect::<String>()).collect::<Vec<_>>().join("\n");
    if text.to_lowercase() != shape.text.to_lowercase() {
        return None;
    }
    for run in paragraphs.iter_mut().flat_map(|p| p.runs.iter_mut().chain(&mut p.bullet)) {
        if let ShapeFont::Named(font) = &run.font
            && let Some(drawn) = gridcraft_model::symbol_text(font, &run.text)
        {
            run.text = drawn;
        }
    }
    Some(ShapeText {
        insets,
        turn: if turn.is_finite() { turn.rem_euclid(360.0) } else { 0.0 },
        sideways: quarter != 0.0,
        anchor: shape.format.anchor.unwrap_or(ShapeTextAnchor::Top),
        wrap: pr.and_then(|p| p.attr("wrap")) != Some("none"),
        paragraphs,
    })
}

struct Base {
    color: Option<Color>,
    scale: f32,
    tighter: f32,
}

/// A percentage, as thousandths of a percent or with its sign.
fn percent(v: &str) -> Option<f32> {
    let v = v.trim();
    let part = v.strip_suffix('%').map_or_else(|| v.parse::<f32>().map(|v| v / 100_000.0), |v| v.parse::<f32>().map(|v| v / 100.0));
    part.ok().filter(|v| v.is_finite()).map(|v| v.clamp(-10.0, 10.0))
}

fn paragraph(p: &El, list: Option<&El>, base: &Base, numbers: &mut [u32; LEVELS]) -> ShapeParagraph {
    let own = p.child("a:pPr");
    let level = own.and_then(|p| p.attr_u32("lvl")).unwrap_or(0).min(LEVELS as u32 - 1) as usize;
    // What the paragraph doesn't say comes from the list style of its level.
    let of_level = list.and_then(|l| l.child(&format!("a:lvl{}pPr", level + 1)));
    let says = |name: &str| own.and_then(|p| p.attr(name)).or_else(|| of_level.and_then(|p| p.attr(name)));
    let holds = |name: &str| own.and_then(|p| p.child(name)).or_else(|| of_level.and_then(|p| p.child(name)));
    let px =
        |name: &str| says(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(-1e8, 1e8) / EMU_PER_PX as f32;
    let defaults = of_level.and_then(|p| p.child("a:defRPr"));
    let run = |text: String, pr: Option<&El>| run(text, pr, defaults, base);
    let mut runs: Vec<ShapeRun> = p
        .elements()
        .filter_map(|e| match e.name.as_str() {
            "a:r" | "a:fld" => Some(run(e.child("a:t").map(|t| t.text().to_string()).unwrap_or_default(), e.child("a:rPr"))),
            "a:br" => Some(run("\n".into(), e.child("a:rPr"))),
            _ => None,
        })
        .collect();
    let empty = runs.iter().all(|r| r.text.is_empty());
    if runs.is_empty() {
        runs.push(run(String::new(), p.child("a:endParaRPr")));
    }
    let size = runs.first().map_or(11.0, |r| r.size);
    let space = |name: &str| {
        let e = holds(name)?;
        if let Some(v) = e.child("a:spcPts").and_then(|s| s.attr_f64("val")) {
            return Some(LineSpacing::Points((v / 100.0).clamp(0.0, 1584.0) as f32));
        }
        e.child("a:spcPct").and_then(|s| s.attr("val")).and_then(percent).map(|v| LineSpacing::Times(v.max(0.0)))
    };
    let gap = |name: &str| match space(name) {
        Some(LineSpacing::Points(v)) => v,
        Some(LineSpacing::Times(v)) => v * size * 1.2,
        None => 0.0,
    };
    let spacing = match space("a:lnSpc") {
        Some(LineSpacing::Times(v)) => LineSpacing::Times((v - base.tighter).max(0.1)),
        Some(points) => points,
        None => LineSpacing::Times((1.0 - base.tighter).max(0.1)),
    };
    // The nearest one that says something about bullets, `buNone` included.
    let kind = [own, of_level]
        .into_iter()
        .flatten()
        .find_map(|p| p.elements().find(|e| matches!(e.name.as_str(), "a:buNone" | "a:buChar" | "a:buAutoNum" | "a:buBlip")));
    let mark = kind.filter(|_| !empty).and_then(|b| match b.name.as_str() {
        "a:buChar" => b.attr("char").map(str::to_string),
        "a:buBlip" => Some("•".into()),
        "a:buAutoNum" => {
            let start = b.attr_u32("startAt").unwrap_or(1).clamp(1, 32767);
            let n = numbers.get(level).copied().unwrap_or(0).max(start - 1) + 1;
            numbers.iter_mut().skip(level).for_each(|v| *v = 0);
            if let Some(v) = numbers.get_mut(level) {
                *v = n;
            }
            Some(numbered(b.attr("type").unwrap_or("arabicPeriod"), n))
        }
        _ => None,
    });
    if kind.is_none_or(|b| b.name != "a:buAutoNum") && !empty {
        numbers.iter_mut().skip(level).for_each(|v| *v = 0);
    }
    let bullet = mark.map(|text| {
        let first = runs.first().cloned();
        let size = match (holds("a:buSzPct").and_then(|s| s.attr("val")).and_then(percent), holds("a:buSzPts").and_then(|s| s.attr_f64("val"))) {
            (Some(part), _) => size * part.clamp(0.25, 4.0),
            (_, Some(points)) => (points / 100.0).clamp(1.0, 4000.0) as f32,
            _ => size,
        };
        let font = holds("a:buFont").and_then(|f| f.attr("typeface")).map(typeface);
        ShapeRun {
            text,
            size,
            bold: first.as_ref().is_some_and(|r| r.bold),
            italic: first.as_ref().is_some_and(|r| r.italic),
            underline: false,
            strike: false,
            rise: 0.0,
            color: holds("a:buClr").and_then(color).or(first.as_ref().and_then(|r| r.color)),
            font: font.or(first.map(|r| r.font)).unwrap_or(ShapeFont::Minor),
        }
    });
    let align = match says("algn") {
        Some("ctr") => ShapeTextAlign::Center,
        Some("r") => ShapeTextAlign::Right,
        _ => ShapeTextAlign::Left,
    };
    ShapeParagraph {
        align,
        rtl: matches!(says("rtl"), Some("1" | "true")),
        margin: px("marL").max(0.0),
        indent: px("indent"),
        bullet,
        before: gap("a:spcBef"),
        after: gap("a:spcAft"),
        spacing,
        runs,
    }
}

fn color(e: &El) -> Option<Color> {
    craft_drawingml::read::color(e).as_ref().and_then(crate::chart::map_dml_color)
}

fn typeface(name: &str) -> ShapeFont {
    match name {
        n if n.starts_with("+mj") => ShapeFont::Major,
        n if n.starts_with('+') || n.is_empty() => ShapeFont::Minor,
        n => ShapeFont::Named(n.to_string()),
    }
}

fn run(text: String, pr: Option<&El>, defaults: Option<&El>, base: &Base) -> ShapeRun {
    let says = |name: &str| pr.and_then(|p| p.attr(name)).or_else(|| defaults.and_then(|p| p.attr(name)));
    let holds = |name: &str| pr.and_then(|p| p.child(name)).or_else(|| defaults.and_then(|p| p.child(name)));
    let on = |name: &str| matches!(says(name), Some("1" | "true"));
    let size = says("sz").and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).map_or(11.0, |v| (v / 100.0).clamp(1.0, 4000.0));
    let rise = says("baseline").and_then(percent).unwrap_or(0.0).clamp(-1.0, 1.0);
    let caps = says("cap") == Some("all");
    ShapeRun {
        text: if caps { text.to_uppercase() } else { text },
        size: size * base.scale.clamp(0.1, 1.0),
        bold: on("b"),
        italic: on("i"),
        underline: says("u").is_some_and(|u| u != "none"),
        strike: says("strike").is_some_and(|s| s != "noStrike"),
        rise,
        color: holds("a:solidFill").and_then(color).or(base.color),
        font: holds("a:latin").and_then(|l| l.attr("typeface")).map_or(ShapeFont::Minor, typeface),
    }
}

/// The `n`th number of a list numbered like `kind` (`arabicPeriod`, `alphaLcParenR`…).
fn numbered(kind: &str, n: u32) -> String {
    let letters = || {
        let letter = char::from(b'a' + ((n - 1) % 26) as u8);
        letter.to_string().repeat(((n - 1) / 26 + 1).min(20) as usize)
    };
    let number = if kind.starts_with("alphaLc") {
        letters()
    } else if kind.starts_with("alphaUc") {
        letters().to_uppercase()
    } else if kind.starts_with("romanLc") {
        roman(n)
    } else if kind.starts_with("romanUc") {
        roman(n).to_uppercase()
    } else {
        n.to_string()
    };
    if kind.ends_with("ParenBoth") {
        format!("({number})")
    } else if kind.ends_with("ParenR") {
        format!("{number})")
    } else if kind.ends_with("Period") {
        format!("{number}.")
    } else {
        number
    }
}

fn roman(mut n: u32) -> String {
    const SIGNS: [(u32, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, sign) in SIGNS {
        while n >= value {
            out.push_str(sign);
            n -= value;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_model::{ShapeFormat, ShapeKind};
    use std::sync::Arc;

    /// A text box read with `body`, whose plain text is `text`.
    fn text_box(body: &str, text: &str) -> Shape {
        let xml = format!(r#"<xdr:sp xmlns:xdr="x" xmlns:a="a"><xdr:spPr/><xdr:txBody>{body}</xdr:txBody></xdr:sp>"#);
        let format = ShapeFormat { text_color: Some(Color::Theme(1, 0)), ..Default::default() };
        let (kind, anchor) = (ShapeKind::TextBox, Default::default());
        let (fill, line, text) = (Color::Auto, Color::Auto, text.to_string());
        let mut shape = Shape { id: 0, kind, anchor, fill, line, text, format, rotation: 0.0, math: Default::default(), source: Default::default() };
        let read = ReadObject::Shape(Box::new(shape.clone()));
        shape.source = ObjectSource(Some(Arc::new(PreservedObject { xml, client_data: None, links: vec![], size: (100.0, 50.0), read })));
        shape
    }

    #[test]
    fn each_paragraph_and_run_has_its_own_look() {
        let body = r#"<a:bodyPr lIns="0" anchor="t"><a:normAutofit fontScale="50000"/></a:bodyPr><a:lstStyle/>
            <a:p><a:pPr algn="ctr"/><a:r><a:rPr sz="2000" b="1"/><a:t>Title</a:t></a:r><a:br/><a:fld id="{1}" type="TxLink"><a:rPr i="1" u="sng"/><a:t>7</a:t></a:fld></a:p>
            <a:p><a:pPr marL="95250" indent="-95250"><a:buFont typeface="Wingdings"/><a:buChar char="&#xA7;"/></a:pPr><a:r><a:rPr sz="1000"><a:latin typeface="Arial"/></a:rPr><a:t>one</a:t></a:r></a:p>
            <a:p><a:pPr><a:buAutoNum type="romanLcParenR" startAt="4"/></a:pPr><a:r><a:t>two</a:t></a:r></a:p>
            <a:p><a:pPr><a:buAutoNum type="romanLcParenR" startAt="4"/></a:pPr><a:r><a:t>three</a:t></a:r></a:p>"#;
        let shape = text_box(body, "Title\n7\none\ntwo\nthree");
        let text = shape_text(&shape).unwrap();
        assert_eq!(text.insets, [0.0, 4.8, 9.6, 4.8]);
        let [title, one, two, three] = &text.paragraphs[..] else { panic!("{text:?}") };
        assert_eq!(title.align, ShapeTextAlign::Center);
        assert_eq!((title.runs[0].size, title.runs[0].bold, title.runs[0].color), (10.0, true, Some(Color::Theme(1, 0))));
        assert_eq!((title.runs[1].text.as_str(), title.runs[2].text.as_str()), ("\n", "7"));
        assert!(title.runs[2].italic && title.runs[2].underline && !title.runs[2].bold);
        assert_eq!((one.margin, one.indent), (10.0, -10.0));
        assert_eq!(one.runs[0].font, ShapeFont::Named("Arial".into()));
        assert_eq!([one, two, three].map(|p| p.bullet.as_ref().unwrap().text.clone()), ["▪", "iv)", "v)"]);
        // The text of a shape that has been edited is the model's.
        assert!(shape_text(&Shape { text: "Other".into(), ..shape }).is_none());
    }

    #[test]
    fn text_on_its_side() {
        let of = |pr: &str| {
            let shape =
                text_box(&format!(r#"<a:bodyPr lIns="9525" tIns="19050" rIns="28575" bIns="38100" {pr}/><a:p><a:r><a:t>Up</a:t></a:r></a:p>"#), "Up");
            let text = shape_text(&Shape { rotation: 30.0, ..shape }).unwrap();
            (text.insets, text.turn, text.sideways)
        };
        assert_eq!(of(""), ([1.0, 2.0, 3.0, 4.0], 0.0, false));
        assert_eq!(of(r#"vert="vert""#), ([2.0, 3.0, 4.0, 1.0], 90.0, true));
        assert_eq!(of(r#"vert="vert270""#), ([4.0, 1.0, 2.0, 3.0], 270.0, true));
        assert_eq!(of(r#"rot="600000" upright="1""#), ([1.0, 2.0, 3.0, 4.0], 340.0, false));
    }

    #[test]
    fn numbers_of_lists() {
        assert_eq!(numbered("alphaUcPeriod", 28), "BB.");
        assert_eq!(numbered("arabicParenBoth", 3), "(3)");
        assert_eq!(numbered("romanUcPlain", 1994), "MCMXCIV");
    }
}
