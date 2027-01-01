//! Changes to a shape made in the object its file had ([`gridcraft_model::PreservedObject`]), so
//! that what they don't touch stays: the other formats of its text, its bullets, its figure…

use std::sync::Arc;

use craft_xml::{El, Node};
use gridcraft_model::{Color, ObjectSource, PreservedObject, ReadObject, Shape, ShapeKind, ShapeTextAlign, ShapeTextAnchor, Theme};

use super::source::{FILLS, replace, resize, restyle};
use super::{parse_craft_fragment, shape_of, srgb, write_plain_shape};

/// What to change in a shape. The text properties are for all of its text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeEdit {
    pub text: Option<String>,
    pub font: Option<String>,
    /// Points.
    pub size: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    /// [`Color::Auto`] is the color of the shape's style.
    pub color: Option<Color>,
    pub align: Option<ShapeTextAlign>,
    pub anchor: Option<ShapeTextAnchor>,
    /// [`Color::Auto`] is no fill.
    pub fill: Option<Color>,
    /// [`Color::Auto`] is no outline.
    pub line: Option<Color>,
    /// Points.
    pub line_width: Option<f64>,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Another figure, by its DrawingML name.
    pub figure: Option<&'static str>,
}

impl ShapeEdit {
    /// Whether it changes the text or how it looks.
    pub fn touches_text(&self) -> bool {
        self.text.is_some()
            || self.font.is_some()
            || self.size.is_some()
            || [self.bold, self.italic, self.underline, self.strike].iter().any(Option::is_some)
            || self.color.is_some()
            || self.align.is_some()
            || self.anchor.is_some()
    }
}

fn is_open(object: &El) -> bool {
    let figure = object.child("xdr:spPr").and_then(|sp| sp.child("a:prstGeom")).and_then(|g| g.attr("prst")).unwrap_or_default();
    object.name == "xdr:cxnSp" || figure == "line" || figure.contains("Connector")
}

/// Whether the shape is a line of some kind, which has no inside to fill or write in.
pub fn shape_is_line(shape: &Shape) -> bool {
    match shape.kind {
        ShapeKind::Line | ShapeKind::Ink => true,
        kind => match from_file(shape).and_then(|from| parse_craft_fragment(&from.xml)) {
            Some(object) => is_open(&object),
            None => kind == ShapeKind::Arrow,
        },
    }
}

fn from_file(shape: &Shape) -> Option<&Arc<PreservedObject>> {
    let ObjectSource(Some(from)) = &shape.source else { return None };
    matches!(&from.read, ReadObject::Shape(read) if read.kind == shape.kind).then_some(from)
}

/// `shape` with `edit` made. `None` for what isn't drawn as a shape, or a line asked to hold text.
pub fn edit_shape(shape: &Shape, theme: &Theme, edit: &ShapeEdit) -> Option<Shape> {
    if matches!(shape.kind, ShapeKind::Ink | ShapeKind::Icon | ShapeKind::WordArt | ShapeKind::Equation) {
        return None;
    }
    let mut new = shape.clone();
    let (mut object, client_data, links) = if let Some(from) = from_file(shape) {
        let mut object = parse_craft_fragment(&from.xml)?;
        if let ReadObject::Shape(read) = &from.read {
            resize(&mut object, from.size, read.rotation, &shape.anchor, Some(shape.rotation));
            restyle(&mut object, read, shape, theme);
        }
        (object, from.client_data.clone(), from.links.clone())
    } else {
        // What painters take for granted in a shape of the model has to be said in a file.
        let thick = matches!(shape.kind, ShapeKind::Line | ShapeKind::Arrow);
        new.format.line_width_pt = shape.format.line_width_pt.or(Some(if thick { 1.5 } else { 0.75 }));
        new.format.font_size = shape.format.font_size.or(Some(11.0));
        if !thick && shape.kind != ShapeKind::TextBox {
            new.format.align = shape.format.align.or(Some(ShapeTextAlign::Center));
            new.format.anchor = shape.format.anchor.or(Some(ShapeTextAnchor::Middle));
        }
        let mut xml = String::new();
        write_plain_shape(&mut xml, &new, shape.id as usize + 1, theme);
        (parse_craft_fragment(&xml)?, None, vec![])
    };
    if let Some(figure) = edit.figure {
        let sp = object.child_mut("xdr:spPr")?;
        sp.child_mut("a:prstGeom")?.set_attr("prst", figure);
        if let Some(ln) = sp.child_mut("a:ln") {
            ln.children.retain(|n| !matches!(n, Node::El(e) if matches!(e.name.as_str(), "a:headEnd" | "a:tailEnd")));
        }
    }
    if edit.flip_h || edit.flip_v {
        let xfrm = object.child_mut("xdr:spPr")?.child_mut("a:xfrm")?;
        for (name, _) in [("flipH", edit.flip_h), ("flipV", edit.flip_v)].into_iter().filter(|(_, on)| *on) {
            if xfrm.flag(name, false) {
                xfrm.remove_attr(name);
            } else {
                xfrm.set_attr(name, 1);
            }
        }
    }
    let before = new.clone();
    if let Some(fill) = edit.fill {
        (new.fill, new.format.no_fill) = (fill, fill == Color::Auto);
    }
    if let Some(line) = edit.line {
        (new.line, new.format.no_line) = (line, line == Color::Auto);
    }
    if let Some(width) = edit.line_width {
        new.format.line_width_pt = Some(width);
    }
    restyle(&mut object, &before, &new, theme);
    if edit.touches_text() {
        if is_open(&object) || object.name != "xdr:sp" {
            return None;
        }
        write_text(&mut object, &new, theme, edit)?;
        // The model says what it would say of the shape once saved.
        let read = shape_of(&object.to_xml(), new.anchor)?;
        new.text = read.text;
        let (no_fill, no_line, width) = (new.format.no_fill, new.format.no_line, new.format.line_width_pt);
        new.format = read.format;
        (new.format.no_fill, new.format.no_line, new.format.line_width_pt) = (no_fill, no_line, width);
    }
    new.source = Default::default();
    let read = ReadObject::Shape(Box::new(new.clone()));
    let size = (new.anchor.width, new.anchor.height);
    new.source = ObjectSource(Some(Arc::new(PreservedObject { xml: object.to_xml(), client_data, links, size, read })));
    Some(new)
}

fn write_text(object: &mut El, shape: &Shape, theme: &Theme, edit: &ShapeEdit) -> Option<()> {
    if object.child("xdr:txBody").is_none() {
        let f = &shape.format;
        let boxed = shape.kind == ShapeKind::TextBox;
        let anchor = match f.anchor.unwrap_or(if boxed { ShapeTextAnchor::Top } else { ShapeTextAnchor::Middle }) {
            ShapeTextAnchor::Top => "t",
            ShapeTextAnchor::Middle => "ctr",
            ShapeTextAnchor::Bottom => "b",
        };
        let align = align_name(f.align.unwrap_or(if boxed { ShapeTextAlign::Left } else { ShapeTextAlign::Center }));
        let size = (f.font_size.unwrap_or(11.0).clamp(1.0, 4000.0) * 100.0).round();
        let body = parse_craft_fragment(&format!(
            "<xdr:txBody><a:bodyPr wrap=\"square\" rtlCol=\"0\" anchor=\"{anchor}\"/><a:lstStyle/><a:p><a:pPr algn=\"{align}\"/><a:endParaRPr lang=\"en-US\" sz=\"{size}\"/></a:p></xdr:txBody>"
        ))?;
        replace(object, &["xdr:txBody"], Some(body), &["xdr:nvSpPr", "xdr:spPr", "xdr:style"]);
    }
    let body = object.child_mut("xdr:txBody")?;
    if let Some(text) = &edit.text {
        set_text(body, text);
    }
    if let Some(anchor) = edit.anchor
        && let Some(pr) = body.child_mut("a:bodyPr")
    {
        pr.set_attr(
            "anchor",
            match anchor {
                ShapeTextAnchor::Top => "t",
                ShapeTextAnchor::Middle => "ctr",
                ShapeTextAnchor::Bottom => "b",
            },
        );
    }
    let looks = edit.font.is_some()
        || edit.size.is_some()
        || edit.color.is_some()
        || [edit.bold, edit.italic, edit.underline, edit.strike].iter().any(Option::is_some);
    for p in body.elements_mut().filter(|e| e.name == "a:p") {
        if let Some(align) = edit.align {
            if p.child("a:pPr").is_none() {
                p.children.insert(0, Node::El(El::new("a:pPr")));
            }
            if let Some(pr) = p.child_mut("a:pPr") {
                pr.set_attr("algn", align_name(align));
            }
        }
        if !looks {
            continue;
        }
        if p.child("a:endParaRPr").is_none() && !p.elements().any(|e| is_run(e) || e.name == "a:br") {
            p.push(El::new("a:endParaRPr"));
        }
        for e in p.elements_mut() {
            if e.name == "a:endParaRPr" {
                dress(e, edit, theme);
            } else if is_run(e) || e.name == "a:br" {
                if e.child("a:rPr").is_none() {
                    e.children.insert(0, Node::El(El::new("a:rPr")));
                }
                if let Some(pr) = e.child_mut("a:rPr") {
                    dress(pr, edit, theme);
                }
            }
        }
    }
    Some(())
}

fn align_name(align: ShapeTextAlign) -> &'static str {
    match align {
        ShapeTextAlign::Left => "l",
        ShapeTextAlign::Center => "ctr",
        ShapeTextAlign::Right => "r",
    }
}

fn is_run(e: &El) -> bool {
    matches!(e.name.as_str(), "a:r" | "a:fld")
}

/// Puts the look of `edit` in the run properties `pr`.
fn dress(pr: &mut El, edit: &ShapeEdit, theme: &Theme) {
    if let Some(size) = edit.size {
        pr.set_attr("sz", (size.clamp(1.0, 4000.0) * 100.0).round());
    }
    for (name, value) in [("b", edit.bold), ("i", edit.italic)] {
        if let Some(on) = value {
            pr.set_attr(name, u8::from(on));
        }
    }
    if let Some(on) = edit.underline {
        pr.set_attr("u", if on { "sng" } else { "none" });
    }
    if let Some(on) = edit.strike {
        pr.set_attr("strike", if on { "sngStrike" } else { "noStrike" });
    }
    if let Some(color) = &edit.color {
        let fill = srgb(color, theme).and_then(|c| parse_craft_fragment(&format!("<a:solidFill>{c}</a:solidFill>")));
        replace(pr, &FILLS, fill, &["a:ln"]);
    }
    if let Some(font) = &edit.font {
        let mut before = vec!["a:ln", "a:effectLst", "a:effectDag", "a:highlight", "a:uLnTx", "a:uLn", "a:uFillTx", "a:uFill"];
        before.extend(FILLS);
        replace(pr, &["a:latin"], Some(El::new("a:latin").with_attr("typeface", font)), &before);
    }
}

enum Item {
    Run(El, String),
    Break(El),
    /// Something that holds no text.
    Other(El),
}

impl Item {
    fn len(&self) -> usize {
        match self {
            Item::Run(_, text) => text.chars().count(),
            Item::Break(_) => 1,
            Item::Other(_) => 0,
        }
    }
}

struct Para {
    pr: Option<El>,
    items: Vec<Item>,
    end: Option<El>,
}

impl Para {
    fn read(p: &El) -> Para {
        let mut para = Para { pr: None, items: vec![], end: None };
        for e in p.elements() {
            match e.name.as_str() {
                "a:pPr" => para.pr = Some(e.clone()),
                "a:endParaRPr" => para.end = Some(e.clone()),
                "a:br" => para.items.push(Item::Break(e.clone())),
                _ if is_run(e) => para.items.push(Item::Run(e.clone(), e.child("a:t").map(|t| t.text().into_owned()).unwrap_or_default())),
                _ => para.items.push(Item::Other(e.clone())),
            }
        }
        para
    }

    fn write(mut self) -> El {
        let mut p = El::new("a:p");
        if let Some(pr) = self.pr {
            p.push(pr);
        }
        // Neighbours that look the same are one run.
        let mut last: Option<(El, String)> = None;
        for item in self.items.drain(..) {
            match item {
                Item::Run(_, text) if text.is_empty() => {}
                Item::Run(run, text) => match &mut last {
                    Some((before, all)) if before.name == "a:r" && run.name == "a:r" && before.child("a:rPr") == run.child("a:rPr") => {
                        all.push_str(&text)
                    }
                    _ => p.children.extend(last.replace((run, text)).map(written)),
                },
                Item::Break(e) | Item::Other(e) => {
                    p.children.extend(last.take().map(written));
                    p.push(e);
                }
            }
        }
        p.children.extend(last.map(written));
        if let Some(end) = self.end {
            p.push(end);
        }
        p
    }

    fn len(&self) -> usize {
        self.items.iter().map(Item::len).sum()
    }
}

fn written((mut run, text): (El, String)) -> Node {
    run.children.retain(|n| !matches!(n, Node::El(e) if e.name == "a:t"));
    run.push(El::new("a:t").with_text(text));
    Node::El(run)
}

/// A field that no longer holds what it stands for is plain text.
fn plain(run: &El) -> El {
    let mut out = El::new("a:r");
    out.children.extend(run.child("a:rPr").cloned().map(Node::El));
    out
}

/// Makes the boundary between the characters before `at` and the rest one between items: the
/// paragraph and the item that starts there.
fn cut(paras: &mut [Para], mut at: usize) -> Option<(usize, usize)> {
    let last = paras.len().checked_sub(1)?;
    for (p, para) in paras.iter_mut().enumerate() {
        let len = para.len();
        if at > len && p < last {
            at -= len + 1;
            continue;
        }
        for i in 0..para.items.len() {
            if at == 0 {
                return Some((p, i));
            }
            let Some(item) = para.items.get_mut(i) else { break };
            let len = item.len();
            if at < len
                && let Item::Run(run, text) = item
            {
                let byte = text.char_indices().nth(at).map_or(text.len(), |(b, _)| b);
                let rest = text.split_off(byte);
                *run = plain(run);
                let rest = Item::Run(run.clone(), rest);
                para.items.insert(i + 1, rest);
                return Some((p, i + 1));
            }
            at = at.saturating_sub(len);
        }
        return Some((p, para.items.len()));
    }
    None
}

/// Changes the text of a body from the first letter that differs to the last one: what goes in
/// looks like what it replaces, or like the text before it.
fn set_text(body: &mut El, text: &str) {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut paras: Vec<Para> = body.children("a:p").map(Para::read).collect();
    if paras.is_empty() {
        paras.push(Para { pr: None, items: vec![], end: None });
    }
    let mut old = Vec::new();
    for (i, para) in paras.iter().enumerate() {
        if i > 0 {
            old.push('\n');
        }
        for item in &para.items {
            match item {
                Item::Run(_, text) => old.extend(text.chars()),
                Item::Break(_) => old.push('\n'),
                Item::Other(_) => {}
            }
        }
    }
    let new: Vec<char> = text.chars().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - start;
    let end = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    let (to, put) = (old.len() - end, new.get(start..new.len() - end).unwrap_or_default());
    if to == start && put.is_empty() {
        return;
    }
    let (Some((p1, i1)), Some((p2, i2))) = (cut(&mut paras, start), cut(&mut paras, to)) else { return };
    let look = |item: &Item| if let Item::Run(run, _) = item { Some(run.child("a:rPr").cloned()) } else { None };
    let Some(first) = paras.get(p1) else { return };
    let replaced = first.items.get(i1).filter(|_| to > start).and_then(look);
    let pr = replaced
        .or_else(|| first.items.get(..i1)?.iter().rev().find_map(look))
        .or_else(|| first.items.get(i1..)?.iter().find_map(look))
        .or_else(|| first.end.clone().map(|e| Some(renamed(e, "a:rPr"))))
        .flatten();
    // Take out what goes.
    if p1 == p2 {
        if let Some(para) = paras.get_mut(p1) {
            para.items.drain(i1..i2.max(i1));
        }
    } else {
        let mut gone = paras.drain(p1 + 1..=p2).collect::<Vec<_>>();
        if let (Some(mut last), Some(para)) = (gone.pop(), paras.get_mut(p1)) {
            para.items.truncate(i1);
            let tail = last.items.split_off(i2);
            if para.items.is_empty() && put.is_empty() {
                para.pr = last.pr;
            }
            para.items.extend(tail);
            para.end = last.end;
        }
    }
    // And put in what comes.
    let Some(para) = paras.get_mut(p1) else { return };
    let tail = para.items.split_off(i1);
    let (own, end) = (para.pr.clone(), para.end.take());
    let end = end.or_else(|| pr.clone().map(|pr| renamed(pr, "a:endParaRPr")));
    let put: String = put.iter().collect();
    let mut lines = put.split('\n').map(|line| {
        let mut run = El::new("a:r");
        run.children.extend(pr.clone().map(Node::El));
        (!line.is_empty()).then(|| Item::Run(run, line.to_string()))
    });
    para.items.extend(lines.next().flatten());
    para.end = end.clone();
    let mut added: Vec<Para> = lines.map(|item| Para { pr: own.clone(), items: item.into_iter().collect(), end: end.clone() }).collect();
    if let Some(last) = added.last_mut() {
        last.items.extend(tail);
    } else {
        para.items.extend(tail);
    }
    paras.splice(p1 + 1..p1 + 1, added);
    let at = body.children.iter().position(|n| matches!(n, Node::El(e) if e.name == "a:p")).unwrap_or(body.children.len());
    body.children.retain(|n| !matches!(n, Node::El(e) if e.name == "a:p"));
    body.children.splice(at..at, paras.into_iter().map(|p| Node::El(p.write())));
}

fn renamed(mut e: El, name: &str) -> El {
    e.name = name.into();
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_model::Anchor;

    const RICH: &str = "<xdr:sp macro=\"\" textlink=\"\"><xdr:nvSpPr><xdr:cNvPr id=\"7\" name=\"Cloud\"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"952500\" cy=\"952500\"/></a:xfrm><a:prstGeom prst=\"cloud\"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val=\"FFCC00\"/></a:solidFill></xdr:spPr><xdr:txBody><a:bodyPr lIns=\"12\" anchor=\"ctr\"/><a:lstStyle/><a:p><a:pPr algn=\"ctr\"/><a:r><a:rPr sz=\"1400\" b=\"1\"/><a:t>Title</a:t></a:r></a:p><a:p><a:pPr><a:buChar char=\"•\"/></a:pPr><a:r><a:rPr sz=\"900\"/><a:t>one </a:t></a:r><a:r><a:rPr sz=\"900\" i=\"1\"/><a:t>two</a:t></a:r><a:br><a:rPr sz=\"900\"/></a:br><a:r><a:rPr sz=\"900\"/><a:t>three</a:t></a:r></a:p></xdr:txBody></xdr:sp>";

    fn rich() -> Shape {
        let anchor = Anchor { width: 100.0, height: 100.0, ..Default::default() };
        let mut shape = shape_of(RICH, anchor).unwrap();
        shape.source = super::super::source::Keeper::made(RICH, &shape, None);
        shape
    }

    fn with_text(shape: &Shape, text: &str) -> Shape {
        let new = edit_shape(shape, &Theme::default(), &ShapeEdit { text: Some(text.into()), ..Default::default() }).unwrap();
        assert_eq!(new.text, text);
        new
    }

    fn xml(shape: &Shape) -> &str {
        &shape.source.0.as_ref().unwrap().xml
    }

    #[test]
    fn new_text_keeps_the_formats_around_it() {
        let shape = rich();
        assert_eq!(shape.text, "Title\none two\nthree");
        let drawn = |s: &Shape| {
            let text = super::super::shape_text::shape_text(s).unwrap();
            text.paragraphs
                .iter()
                .map(|p| (p.bullet.is_some(), p.runs.iter().map(|r| (r.text.clone(), r.bold, r.italic)).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        let run = |t: &str, b, i| (t.to_string(), b, i);
        let rest = vec![run("\n", false, false), run("three", false, false)];
        let second = |first: Vec<(String, bool, bool)>| (true, first.into_iter().chain(rest.clone()).collect::<Vec<_>>());
        let new = with_text(&shape, "Title!\none two\nthree");
        assert_eq!(drawn(&new), vec![(false, vec![run("Title!", true, false)]), second(vec![run("one ", false, false), run("two", false, true)])]);
        let new = with_text(&shape, "Title\none tXo\nthree");
        assert_eq!(drawn(&new)[1], second(vec![run("one ", false, false), run("tXo", false, true)]));
        // A new paragraph is like the one it comes from, bullet and all.
        let new = with_text(&shape, "Title\none\nnew two\nthree");
        assert_eq!(drawn(&new)[1], (true, vec![run("one", false, false)]));
        assert_eq!(drawn(&new)[2], second(vec![run("new ", false, false), run("two", false, true)]));
        // Without the first paragraph, the second stays as it was.
        let new = with_text(&shape, "one two\nthree");
        assert_eq!(drawn(&new), vec![second(vec![run("one ", false, false), run("two", false, true)])]);
        // All gone and written again.
        let empty = with_text(&shape, "");
        let new = with_text(&empty, "Ñandú 😀");
        assert!(xml(&new).contains("cloud") && xml(&new).contains("lIns=\"12\""));
        assert!(new.format.bold);
    }

    #[test]
    fn every_change_of_text_reads_back() {
        let shape = rich();
        let all: Vec<char> = shape.text.chars().collect();
        for from in 0..=all.len() {
            for to in from..=all.len() {
                for put in ["", "x", "a\nb", "\n", "\n\n"] {
                    let text: String = all[..from].iter().collect::<String>() + put + &all[to..].iter().collect::<String>();
                    with_text(&shape, &text);
                }
            }
        }
    }

    #[test]
    fn a_look_goes_to_all_the_text_and_leaves_the_rest() {
        let edit = ShapeEdit {
            underline: Some(true),
            color: Some(Color::rgb(1, 2, 3)),
            size: Some(20.0),
            fill: Some(Color::Auto),
            flip_h: true,
            ..Default::default()
        };
        let new = edit_shape(&rich(), &Theme::default(), &edit).unwrap();
        let text = super::super::shape_text::shape_text(&new).unwrap();
        let runs: Vec<_> = text.paragraphs.iter().flat_map(|p| &p.runs).collect();
        assert!(runs.iter().all(|r| r.underline && r.size == 20.0 && r.color == Some(Color::rgb(1, 2, 3))));
        assert!(runs.iter().any(|r| r.italic) && runs.iter().any(|r| r.bold));
        assert!(new.format.no_fill && xml(&new).contains("flipH=\"1\"") && xml(&new).contains("prst=\"cloud\""));
        let back = edit_shape(&new, &Theme::default(), &ShapeEdit { flip_h: true, ..Default::default() }).unwrap();
        assert!(!xml(&back).contains("flipH"));
    }

    #[test]
    fn a_line_holds_no_text() {
        let mut shape = rich();
        shape.source = Default::default();
        shape.kind = ShapeKind::Arrow;
        assert!(shape_is_line(&shape));
        assert!(edit_shape(&shape, &Theme::default(), &ShapeEdit { text: Some("x".into()), ..Default::default() }).is_none());
        let block = edit_shape(&shape, &Theme::default(), &ShapeEdit { figure: Some("rightArrow"), ..Default::default() }).unwrap();
        assert!(!shape_is_line(&block));
        assert_eq!(with_text(&block, "x").kind, ShapeKind::Arrow);
    }
}
