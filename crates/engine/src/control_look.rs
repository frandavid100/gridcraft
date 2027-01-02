//! How form controls look: plain shapes, for the screen and for paper.

use gridcraft_core::{RangeRef, Value, addr::split_sheet};
use gridcraft_model::{
    Anchor, AnchorMode, Color, ControlKind, FormControl, GroupPart, KeptControl, KeptControlKind, Shape, ShapeFormat, ShapeKind, ShapeTextAlign,
    ShapeTextAnchor, Workbook,
};

use crate::cmd::controls::link_target;

const LINE: Color = Color::Rgb(0x8A_8A8A);
const PAPER: Color = Color::Rgb(0xFF_FFFF);
const FACE: Color = Color::Rgb(0xEC_ECEC);
const TRACK: Color = Color::Rgb(0xF4_F4F4);
const THUMB: Color = Color::Rgb(0xC4_C4C4);
const MARK: Color = Color::Rgb(0x40_4040);
const CHOSEN: Color = Color::Rgb(0xD3_E3F8);
/// Sides of a mark, and of the button of a drop-down list, in pixels.
const BOX: f32 = 12.0;
const BUTTON: f32 = 17.0;

/// A place in the control: left, top, width and height in pixels.
type Place = (f32, f32, f32, f32);

struct Look {
    at: Anchor,
    shapes: Vec<Shape>,
}

impl Look {
    fn new(at: Anchor) -> Self {
        // On paper what is sized with the cells is stretched as they are: all of a control has to be.
        Look { at: Anchor { mode: AnchorMode::MoveAndSize, ..at }, shapes: vec![] }
    }

    fn add(&mut self, kind: ShapeKind, (x, y, w, h): Place, fill: Option<Color>, line: Option<Color>) -> &mut Shape {
        let anchor = Anchor { dx: self.at.dx + x, dy: self.at.dy + y, width: w.max(0.0), height: h.max(0.0), ..self.at };
        self.shapes.push(Shape {
            id: 0,
            kind,
            anchor,
            fill: fill.unwrap_or_default(),
            line: line.unwrap_or_default(),
            text: String::new(),
            format: ShapeFormat { no_fill: fill.is_none(), no_line: line.is_none(), line_width_pt: Some(0.75), ..ShapeFormat::default() },
            rotation: 0.0,
            math: Default::default(),
            source: Default::default(),
        });
        let last = self.shapes.len() - 1;
        &mut self.shapes[last]
    }

    /// A triangle that points up (0), right (90), down (180) or left (270).
    fn arrow(&mut self, (x, y): (f32, f32), rotation: f32) {
        self.add(ShapeKind::Triangle, (x - 3.5, y - 2.5, 7.0, 5.0), Some(MARK), None).rotation = rotation;
    }

    fn text(&mut self, place: Place, text: &str, c: &KeptControl, align: ShapeTextAlign, anchor: ShapeTextAnchor) {
        if text.is_empty() || place.2 <= 0.0 {
            return;
        }
        let shape = self.add(ShapeKind::TextBox, place, None, None);
        shape.text = text.to_string();
        shape.format.font = c.font.clone();
        shape.format.font_size = Some(c.size);
        shape.format.text_color = c.color;
        shape.format.align = Some(align);
        shape.format.anchor = Some(anchor);
    }
}

/// The shapes of a button, a slider or a spin button.
pub fn shapes(c: &FormControl) -> Vec<Shape> {
    let mut look = Look::new(c.anchor);
    let (w, h) = (c.anchor.width, c.anchor.height);
    match c.kind {
        ControlKind::Button => {
            let face = look.add(ShapeKind::RoundedRectangle, (0.0, 0.0, w, h), Some(FACE), Some(LINE));
            face.text = c.text.split_whitespace().collect::<Vec<_>>().join(" ");
            face.format.font_size = Some(9.0);
            face.format.text_color = Some(Color::Rgb(0));
        }
        ControlKind::Slider => {
            look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h), Some(TRACK), Some(LINE));
            let (long, across) = if c.horizontal { (w, h) } else { (h, w) };
            let end = across.min(long / 3.0);
            let part = (c.value.saturating_sub(c.min) as f32 / c.max.saturating_sub(c.min).max(1) as f32).clamp(0.0, 1.0);
            let size = ((long - 2.0 * end) * 0.2).max(6.0).min((long - 2.0 * end).max(0.0));
            let at = end + (long - 2.0 * end - size).max(0.0) * part;
            if c.horizontal {
                look.add(ShapeKind::RoundedRectangle, (at, 2.0, size, h - 4.0), Some(THUMB), None);
                look.arrow((end / 2.0, h / 2.0), 270.0);
                look.arrow((w - end / 2.0, h / 2.0), 90.0);
            } else {
                look.add(ShapeKind::RoundedRectangle, (2.0, at, w - 4.0, size), Some(THUMB), None);
                look.arrow((w / 2.0, end / 2.0), 0.0);
                look.arrow((w / 2.0, h - end / 2.0), 180.0);
            }
        }
        ControlKind::Spin => {
            look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h / 2.0), Some(FACE), Some(LINE));
            look.add(ShapeKind::Rectangle, (0.0, h / 2.0, w, h / 2.0), Some(FACE), Some(LINE));
            look.arrow((w / 2.0, h / 4.0), 0.0);
            look.arrow((w / 2.0, h * 0.75), 180.0);
        }
    }
    look.shapes
}

/// Draws again the kept controls whose cells have changed.
pub(crate) fn refresh(wb: &mut Workbook) {
    for si in 0..wb.sheets.len() {
        let Some(sheet) = wb.sheet(si) else { continue };
        let mut changed = vec![];
        // The first button of a group has the cell of them all.
        let (mut radio, mut cell) = (0, None);
        for (i, o) in sheet.kept_objects.iter().enumerate() {
            let Some(c) = o.control.as_deref() else { continue };
            if c.kind == KeptControlKind::Radio {
                (radio, cell) = if c.first { (1, c.link.as_deref()) } else { (radio + 1, cell) };
            }
            let link = c.link.as_deref().or(cell.filter(|_| c.kind == KeptControlKind::Radio));
            let parts = parts(wb, si, c, link, o.read, radio);
            if parts != o.parts {
                changed.push((i, parts));
            }
        }
        if changed.is_empty() {
            continue;
        }
        let Some(sheet) = wb.sheet_mut(si) else { continue };
        for (i, parts) in changed {
            if let Some(o) = sheet.kept_objects.get_mut(i) {
                o.parts = parts;
            }
        }
    }
}

/// The shapes of a control on the sheet `si`, which shows the cell `link`; `radio` is its place in
/// its group.
fn parts(wb: &Workbook, si: usize, c: &KeptControl, link: Option<&str>, at: Anchor, radio: u32) -> Vec<GroupPart> {
    let linked = link.and_then(|l| link_target(wb, si, l)).and_then(|(s, cell)| Some(wb.sheet(s)?.value(cell)));
    let number = linked.as_ref().and_then(|v| if let Value::Number(n) = v { Some(*n) } else { None });
    let state = match (c.kind, &linked) {
        (KeptControlKind::CheckBox, Some(Value::Bool(on))) => u32::from(*on),
        (KeptControlKind::CheckBox, Some(Value::Error(_))) => 2,
        (KeptControlKind::Radio, _) if number.is_some() => u32::from(number == Some(f64::from(radio))),
        (KeptControlKind::DropDown | KeptControlKind::List, _) => number.map_or(c.state, |n| n.clamp(0.0, 1e6) as u32),
        _ => c.state,
    };
    let mut look = Look::new(at);
    let (w, h) = (at.width, at.height);
    let (left, middle) = (ShapeTextAlign::Left, ShapeTextAnchor::Middle);
    match c.kind {
        KeptControlKind::CheckBox | KeptControlKind::Radio => {
            let place = (2.0, (h - BOX) / 2.0, BOX, BOX);
            let round = c.kind == KeptControlKind::Radio;
            look.add(if round { ShapeKind::Ellipse } else { ShapeKind::Rectangle }, place, Some(PAPER), Some(LINE));
            let inner = |by: f32| (place.0 + by, place.1 + by, BOX - 2.0 * by, BOX - 2.0 * by);
            match state {
                0 => {}
                _ if round => {
                    look.add(ShapeKind::Ellipse, inner(3.5), Some(MARK), None);
                }
                2 => {
                    look.add(ShapeKind::Rectangle, inner(3.0), Some(THUMB), None);
                }
                _ => {
                    // The two strokes of the mark; a line goes down to the right, turned over it goes up.
                    let mut stroke = |at: Place, rotation: f32| {
                        let line = look.add(ShapeKind::Line, at, None, Some(MARK));
                        line.rotation = rotation;
                        line.format.line_width_pt = Some(1.5);
                    };
                    stroke((place.0 + 2.5, place.1 + 6.0, 2.7, 2.7), 0.0);
                    // As long as 5 across and 6 up, turned about its middle.
                    let (dx, dy) = (4.8f32, 5.9f32);
                    let long = dx.hypot(dy);
                    let (cx, cy) = (place.0 + 5.2 + dx / 2.0, place.1 + 8.7 - dy / 2.0);
                    stroke((cx - long / 2.0, cy, long, 0.0), 360.0 - dy.atan2(dx).to_degrees());
                }
            }
            look.text((BOX + 4.0, 0.0, w - BOX - 4.0, h), &c.text, c, c.align, middle);
        }
        KeptControlKind::DropDown => {
            look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h), Some(PAPER), Some(LINE));
            let chosen = entries(wb, si, c, state.saturating_sub(1), usize::from(state > 0));
            look.text((1.0, 0.0, w - BUTTON, h), chosen.first().map_or(c.text.as_str(), String::as_str), c, left, middle);
            look.arrow((w - BUTTON / 2.0, h / 2.0), 180.0);
        }
        KeptControlKind::List => {
            look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h), Some(PAPER), Some(LINE));
            let row = (c.size * 96.0 / 72.0 * 1.25).ceil().max(2.0);
            for (i, entry) in entries(wb, si, c, c.top, ((h / row) as usize).min(500)).iter().enumerate() {
                let y = 1.0 + i as f32 * row;
                if c.top + i as u32 + 1 == state {
                    look.add(ShapeKind::Rectangle, (1.0, y, w - 2.0, row), Some(CHOSEN), None);
                }
                look.text((1.0, y, w - 2.0, row), entry, c, left, middle);
            }
        }
        KeptControlKind::GroupBox => {
            // Its caption interrupts the line above.
            let top = if c.text.is_empty() { 0.0 } else { c.size * 0.8 };
            let caption = if c.text.is_empty() { 0.0 } else { c.text.chars().count() as f32 * c.size * 0.72 + 8.0 };
            let caption = caption.min((w - 16.0).max(0.0));
            let mut line = |at: Place| {
                look.add(ShapeKind::Rectangle, at, Some(THUMB), None);
            };
            line((0.0, top, 1.0, h - top));
            line((w - 1.0, top, 1.0, h - top));
            line((0.0, h - 1.0, w, 1.0));
            line((0.0, top, 8.0, 1.0));
            line((8.0 + caption, top, w - 8.0 - caption, 1.0));
            look.text((9.0, 0.0, w - 17.0, c.size * 1.8), &c.text, c, left, ShapeTextAnchor::Top);
        }
        KeptControlKind::Label => look.text((0.0, 0.0, w, h), &c.text, c, c.align, ShapeTextAnchor::Top),
        KeptControlKind::Edit => {
            look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h), Some(PAPER), Some(LINE));
            look.text((1.0, 0.0, w - 2.0, h), &c.text, c, c.align, ShapeTextAnchor::Top);
        }
    }
    look.shapes.into_iter().map(|s| GroupPart::Shape(Box::new(s))).collect()
}

/// `count` entries of a list, without the first `skip`.
fn entries(wb: &Workbook, si: usize, c: &KeptControl, skip: u32, count: usize) -> Vec<String> {
    let Some(text) = c.items.as_deref() else { return vec![] };
    let named = wb.names.iter().find(|n| gridcraft_core::same_name(&n.name, text)).map(|n| n.formula.clone());
    let text = named.as_deref().unwrap_or(text).trim().trim_start_matches('=');
    let (sheet, body) = split_sheet(text);
    let at = sheet.map_or(Some(si), |name| wb.sheet_index(&name));
    let Some((sheet, range)) = at.and_then(|i| wb.sheet(i)).zip(RangeRef::parse(&body.replace('$', ""))) else { return vec![] };
    let rows = range.start.row.saturating_add(skip)..=range.end.row;
    rows.take(count).map(|row| crate::display::cell_text(wb, sheet, gridcraft_core::CellRef::new(row, range.start.col))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_core::CellRef;
    use gridcraft_model::KeptObject;

    fn control(kind: KeptControlKind, link: &str) -> KeptObject {
        let anchor = Anchor { width: 100.0, height: 20.0, ..Anchor::default() };
        let c = KeptControl {
            kind,
            text: String::new(),
            font: None,
            size: 8.0,
            color: None,
            align: ShapeTextAlign::Left,
            link: Some(link.into()),
            items: Some("Sheet1!$A$1:$A$3".into()),
            state: 0,
            top: 0,
            first: true,
        };
        KeptObject { element: 0, anchor, read: anchor, parts: vec![], over: true, print: true, control: Some(Box::new(c)) }
    }

    #[test]
    fn controls_follow_their_cells() {
        let mut wb = Workbook::new();
        let sheet = wb.sheet_mut(0).unwrap();
        for (row, text) in ["one", "two", "three"].into_iter().enumerate() {
            sheet.set_value(CellRef::new(row as u32, 0), Value::Text(text.into()));
        }
        sheet.kept_objects = vec![control(KeptControlKind::DropDown, "$B$1"), control(KeptControlKind::CheckBox, "$B$2")];
        let mut look = |list: f64, on: bool| {
            let sheet = wb.sheet_mut(0).unwrap();
            sheet.set_value(CellRef::new(0, 1), Value::Number(list));
            sheet.set_value(CellRef::new(1, 1), Value::Bool(on));
            refresh(&mut wb);
            let objects = &wb.sheet(0).unwrap().kept_objects;
            let text =
                objects[0].parts.iter().find_map(|p| if let GroupPart::Shape(s) = p { Some(s.text.clone()).filter(|t| !t.is_empty()) } else { None });
            (text, objects[1].parts.len())
        };
        assert_eq!(look(2.0, false), (Some("two".to_string()), 1));
        assert_eq!(look(3.0, true), (Some("three".to_string()), 3));
        assert_eq!(look(0.0, false), (None, 1));
    }

    #[test]
    fn option_buttons_follow_the_cell_of_the_first() {
        let mut wb = Workbook::new();
        let radio = |link: Option<&str>| {
            let mut o = control(KeptControlKind::Radio, "");
            let c = o.control.as_mut().unwrap();
            (c.first, c.link) = (link.is_some(), link.map(String::from));
            o
        };
        wb.sheet_mut(0).unwrap().kept_objects = vec![radio(Some("$B$1")), radio(None), radio(None), radio(Some("$B$2")), radio(None)];
        let mut on = |first: f64, second: f64| {
            let sheet = wb.sheet_mut(0).unwrap();
            sheet.set_value(CellRef::new(0, 1), Value::Number(first));
            sheet.set_value(CellRef::new(1, 1), Value::Number(second));
            refresh(&mut wb);
            wb.sheet(0).unwrap().kept_objects.iter().map(|o| o.parts.len() > 1).collect::<Vec<_>>()
        };
        assert_eq!(on(3.0, 1.0), [false, false, true, true, false]);
        assert_eq!(on(1.0, 2.0), [true, false, false, false, true]);
    }
}
