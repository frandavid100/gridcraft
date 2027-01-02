//! How form controls and slicers look: plain shapes, for the screen and for paper.

use std::collections::HashMap;

use gridcraft_core::{CellRef, RangeRef, Value, addr::split_sheet};
use gridcraft_model::{
    Anchor, AnchorMode, Color, ControlKind, FilterCriterion, FormControl, GroupPart, KeptControl, KeptControlKind, KeptSlicer, KeptSlicerItems,
    Shape, ShapeFormat, ShapeKind, ShapeTextAlign, ShapeTextAnchor, SlicerFace, Workbook,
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
            if let Some(s) = o.slicer.as_deref() {
                let parts = slicer_parts(wb, s, o.read);
                if parts != o.parts {
                    changed.push((i, parts));
                }
                continue;
            }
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

/// Room around what is in a slicer, and between its buttons.
const ROOM: f32 = 7.0;
const GAP: f32 = 2.0;
const BAR: f32 = 15.0;

/// The shapes of a slicer: its frame, its caption and the buttons that fit.
fn slicer_parts(wb: &Workbook, s: &KeptSlicer, at: Anchor) -> Vec<GroupPart> {
    let mut look = Look::new(at);
    let (w, h) = (at.width, at.height);
    let family = wb.theme.minor_font.as_str();
    look.add(ShapeKind::Rectangle, (0.0, 0.0, w, h), s.look.whole.fill, s.look.whole.line);
    let label = |look: &mut Look, place: Place, text: &str, face: SlicerFace, size: f32| {
        // What doesn't fit is cut, in a single line.
        let font = gridcraft_pdf::Font::named(family, face.bold, false);
        let (room, size_px) = (place.2 - 6.0, size * 96.0 / 72.0);
        let (mut used, mut shown) = (0.0, String::new());
        for c in text.chars().map(|c| if c.is_whitespace() { '\u{a0}' } else { c }) {
            used += gridcraft_pdf::text_width(font, size_px, c.encode_utf8(&mut [0; 4]));
            if used > room {
                break;
            }
            shown.push(c);
        }
        if shown.is_empty() {
            return;
        }
        let shape = look.add(ShapeKind::TextBox, place, None, None);
        shape.text = shown;
        shape.format.bold = face.bold;
        shape.format.font = Some(family.to_string());
        shape.format.font_size = Some(size);
        shape.format.text_color = Some(face.ink);
        shape.format.align = Some(ShapeTextAlign::Left);
        shape.format.anchor = Some(ShapeTextAnchor::Middle);
    };
    let [caption_size, size] = s.look.sizes;
    let mut top = ROOM;
    if let Some(caption) = &s.caption {
        let header = (caption_size * 96.0 / 72.0 * 1.25 + 10.0).round();
        if s.look.header.fill.is_some() {
            look.add(ShapeKind::Rectangle, (1.0, 1.0, w - 2.0, header - 1.0), s.look.header.fill, None);
        }
        label(&mut look, (ROOM - 2.0, 1.0, w - 2.0 * ROOM + 4.0, header - 1.0), caption, s.look.header, caption_size);
        if s.look.header.line.is_some() {
            look.add(ShapeKind::Rectangle, (ROOM, header, w - 2.0 * ROOM, 1.0), s.look.header.line, None);
        }
        top = header + 6.0;
    }
    let items = slicer_items(wb, s);
    let columns = s.columns.max(1) as usize;
    let rows = items.len().div_ceil(columns);
    let fit = (((h - top - ROOM + GAP) / (s.row + GAP)).floor().max(1.0) as usize).min(1000);
    let scrolled = rows > fit;
    let wide = w - 2.0 * ROOM - if scrolled { BAR } else { 0.0 };
    let each = (wide - GAP * (columns - 1) as f32) / columns as f32;
    let first = if scrolled { (s.start as usize / columns).min(rows - fit) } else { 0 };
    if each >= 1.0 {
        for (i, (text, chosen, data)) in items.iter().skip(first * columns).take(fit * columns).enumerate() {
            let place = (ROOM + (i % columns) as f32 * (each + GAP), top + (i / columns) as f32 * (s.row + GAP), each, s.row);
            let face = s.look.items[usize::from(!chosen) * 2 + usize::from(!data)];
            look.add(ShapeKind::Rectangle, place, face.fill, face.line);
            label(&mut look, (place.0 + 2.0, place.1, place.2 - 4.0, place.3), text, face, size);
        }
    }
    if scrolled {
        let long = (h - top - ROOM).max(0.0);
        let thumb = (long * fit as f32 / rows as f32).max(12.0).min(long);
        let down = (long - thumb) * first as f32 / (rows - fit) as f32;
        look.add(ShapeKind::Rectangle, (w - ROOM - BAR + 4.0, top, BAR - 4.0, long), Some(TRACK), None);
        look.add(ShapeKind::RoundedRectangle, (w - ROOM - BAR + 5.0, top + down, BAR - 6.0, thumb), Some(THUMB), None);
    }
    look.shapes.into_iter().map(|s| GroupPart::Shape(Box::new(s))).collect()
}

/// The items of a slicer: what they say, whether each is chosen, and whether it has data.
fn slicer_items(wb: &Workbook, s: &KeptSlicer) -> Vec<(String, bool, bool)> {
    let said = |v: &Value, date: bool| match v {
        Value::Empty => "(blank)".to_string(),
        v => crate::display::value_text_as(wb, v, if date { "m/d/yyyy" } else { "General" }),
    };
    let (target, descending) = match &s.items {
        KeptSlicerItems::Listed(items) => return items.iter().map(|i| (said(&i.value, i.date), i.chosen, i.data)).collect(),
        KeptSlicerItems::Column { target, descending } => (target, *descending),
    };
    let Some((table, column)) = gridcraft_xlsx::slicer_column(wb, target) else { return vec![] };
    let Some((si, t)) = wb.sheets.iter().enumerate().find_map(|(i, s)| Some((i, s.tables.iter().find(|t| t.id == table)?))) else { return vec![] };
    let Some(sheet) = wb.sheet(si) else { return vec![] };
    let col = t.range.start.col + column as u32;
    let (first, last) = (t.range.start.row + u32::from(t.header_row), t.range.end.row.saturating_sub(u32::from(t.totals_row)));
    // Each value once, by its number or its text, and whether a row with it is in sight.
    #[derive(PartialEq, Eq, Hash)]
    enum Key {
        Number(u64),
        Text(std::sync::Arc<str>),
        Other(String),
    }
    let mut found: HashMap<Key, (CellRef, bool)> = HashMap::new();
    for row in (first..=last).take(MAX_ROWS) {
        let cell = CellRef::new(row, col);
        let key = match sheet.value(cell) {
            Value::Number(n) => Key::Number(n.to_bits()),
            Value::Text(t) => Key::Text(t.clone()),
            v => Key::Other(format!("{v:?}")),
        };
        let seen = !sheet.is_row_hidden(row);
        found.entry(key).and_modify(|f| f.1 |= seen).or_insert((cell, seen));
    }
    let filter = t.filter.iter().find(|(c, _)| *c as usize == column).map(|(_, f)| f);
    let mut items: HashMap<String, (Value, String, bool)> = HashMap::new();
    // In the order of the column: an item is written as its first cell is.
    let mut found: Vec<(CellRef, bool)> = found.into_values().collect();
    found.sort_unstable_by_key(|(cell, _)| cell.row);
    for (cell, seen) in found {
        let text = crate::display::cell_text_in(wb, sheet, cell, &wb.region);
        let value = if text.is_empty() { Value::Empty } else { sheet.value(cell).clone() };
        items.entry(text.to_lowercase()).and_modify(|i| i.2 |= seen).or_insert((value, text, seen));
    }
    let mut items: Vec<(Value, String, bool)> = items.into_values().collect();
    let rank = |v: &Value| match v {
        Value::Number(_) => 0,
        Value::Text(_) => 1,
        Value::Empty => 3,
        _ => 2,
    };
    items.sort_by(|a, b| {
        let by = match (&a.0, &b.0) {
            (Value::Number(a), Value::Number(b)) => a.total_cmp(b),
            _ => rank(&a.0).cmp(&rank(&b.0)).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())),
        };
        if descending { by.reverse() } else { by }
    });
    let mut out: Vec<_> = items
        .into_iter()
        .map(|(value, text, seen)| {
            let chosen = match filter {
                None => true,
                Some(FilterCriterion::Values { values, blanks, .. }) => {
                    if value == Value::Empty {
                        *blanks
                    } else {
                        values.iter().any(|v| v.trim().eq_ignore_ascii_case(text.trim()))
                    }
                }
                Some(_) => seen,
            };
            // What its own filter hides may have data.
            (if value == Value::Empty { said(&value, false) } else { text }, chosen, seen || !chosen)
        })
        .collect();
    out.sort_by_key(|i| !i.2);
    out
}

/// The most rows of a table whose values a slicer shows.
const MAX_ROWS: usize = 1_048_576;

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
        KeptObject { element: 0, anchor, read: anchor, parts: vec![], over: true, print: true, control: Some(Box::new(c)), slicer: None }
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

    /// The labels and the fills of the buttons of a slicer, one after another.
    fn buttons(wb: &Workbook) -> Vec<(String, Option<Color>)> {
        let shapes: Vec<&Shape> =
            wb.sheet(0).unwrap().kept_objects[0].parts.iter().filter_map(|p| if let GroupPart::Shape(s) = p { Some(&**s) } else { None }).collect();
        let named = |pair: &[&Shape]| (!pair[1].text.is_empty()).then(|| (pair[1].text.clone(), (!pair[0].format.no_fill).then_some(pair[0].fill)));
        shapes.windows(2).filter_map(named).collect()
    }

    #[test]
    fn slicers_show_the_values_of_their_column() {
        use gridcraft_model::{SlicerLook, SlicerTarget, Table, TableColumn};
        let mut wb = Workbook::new();
        let sheet = wb.sheet_mut(0).unwrap();
        for (row, text) in ["Name", "pear", "Apple", "apple", ""].into_iter().enumerate() {
            sheet.set_value(CellRef::new(row as u32, 0), if text.is_empty() { Value::Empty } else { Value::Text(text.into()) });
        }
        let range = RangeRef::parse("A1:A5").unwrap();
        let column = TableColumn {
            name: "Name".into(),
            totals: Default::default(),
            totals_label: None,
            formula: None,
            unique_name: None,
            query_field_id: None,
            xml: None,
        };
        sheet.tables.push(Table {
            id: 1,
            name: "T".into(),
            range,
            header_row: true,
            totals_row: false,
            columns: vec![column],
            style: String::new(),
            banded_rows: false,
            banded_cols: false,
            first_col: false,
            last_col: false,
            filter_button: true,
            filter: vec![],
            table_type: None,
            connection_id: None,
            query_table: None,
        });
        let face = |c: u32| SlicerFace { fill: Some(Color::Rgb(c)), line: None, ink: Color::Auto, bold: false };
        let mut o = control(KeptControlKind::Label, "");
        o.control = None;
        (o.read.width, o.read.height) = (150.0, 300.0);
        o.slicer = Some(Box::new(KeptSlicer {
            caption: Some("Fruit and  veg".into()),
            columns: 1,
            row: 24.0,
            start: 0,
            items: KeptSlicerItems::Column {
                target: SlicerTarget::Table { table: 1, column: "Name".into(), index: 0, columns: 1 },
                descending: false,
            },
            look: SlicerLook { whole: face(0), header: face(9), sizes: [11.0; 2], items: [face(1), face(2), face(3), face(4)] },
        }));
        sheet.kept_objects = vec![o];
        refresh(&mut wb);
        let all = |list: &[(&str, u32)]| list.iter().map(|(t, c)| (t.to_string(), Some(Color::Rgb(*c)))).collect::<Vec<_>>();
        assert_eq!(buttons(&wb), all(&[("Fruit\u{a0}and\u{a0}\u{a0}veg", 9), ("Apple", 1), ("pear", 1), ("(blank)", 1)]));
        // It follows the filter of the table, and its cells.
        let sheet = wb.sheet_mut(0).unwrap();
        sheet.tables[0].filter = vec![(0, FilterCriterion::Values { values: vec!["Apple".into()], blanks: false, identities: vec![] })];
        sheet.set_value(CellRef::new(4, 0), Value::Number(7.0));
        refresh(&mut wb);
        assert_eq!(buttons(&wb)[1..], all(&[("7", 3), ("Apple", 1), ("pear", 3)]));
        // What doesn't fit is reached with its bar.
        let sheet = wb.sheet_mut(0).unwrap();
        sheet.kept_objects[0].read.height = 70.0;
        sheet.kept_objects[0].slicer.as_mut().unwrap().start = 2;
        refresh(&mut wb);
        assert_eq!(buttons(&wb)[1..], all(&[("pear", 3)]));
    }
}
