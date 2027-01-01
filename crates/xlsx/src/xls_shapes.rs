//! The shapes of an `.xls` sheet: rectangles, lines, block arrows, text boxes, freehand figures.
//! The file has them as an Office drawing ([MS-ODRAW]), a tree of records, each with its version
//! and instance, its type and its length. What a shape looks like is a list of numbered
//! properties; its text and what kind of object it is are in records of the sheet, which stand
//! where the shape's own record of them ends. Each is made into the DrawingML of an `.xlsx`, which
//! says the same things, and read as such: so it is shown and saved whole.

use std::collections::HashMap;
use std::fmt::Write;

use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS};
use gridcraft_model::{
    Anchor, AnchorMode, CONTROL_MAX, Color, ControlKind, Font, FormControl, Image, KeptControl, KeptControlKind, KeptObject, LineIndex, Shape,
    ShapeTextAlign, Sheet, Underline,
};

use crate::drawing::{Keeper, Looks, shape_of};
use crate::tables::EMU_PER_PX;
use crate::xls_blips::Blips;
use crate::xml::{esc, esc_attr};

/// Bytes of the drawing of a sheet.
const MAX_DRAWING: usize = 64 << 20;
const MAX_DEPTH: usize = 16;
/// Shapes read from one sheet, and points of one figure.
const MAX_SHAPES: usize = 20_000;
const MAX_PICTURES: usize = 65_536;
const MAX_POINTS: usize = 100_000;

/// The text of a shape, from a TxO record.
#[derive(Debug, Default)]
pub(crate) struct Text {
    pub text: String,
    /// Where each run starts, in UTF-16 units, and its font.
    pub runs: Vec<(u16, u16)>,
    /// The alignments: horizontal in bits 1 to 3 and vertical in 4 to 6.
    pub flags: u16,
}

/// What an object says of a form control.
#[derive(Debug, Default)]
pub(crate) struct Control {
    pub locked: bool,
    pub print: bool,
    /// The cell with its value and the cells with its entries, as reference text.
    pub link: Option<String>,
    pub items: Option<String>,
    /// Checked or not, or the number of the entry chosen.
    pub state: u16,
    /// The first option button of its group.
    pub first: bool,
    /// Its value, the least and the most, and how much an arrow and the track change it.
    pub numbers: [u32; 5],
    pub horizontal: bool,
}

/// How much of a drawing could not be read.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Lost {
    pub shapes: u32,
    pub controls: u32,
}

/// The drawing of a sheet, with the records that complete its shapes by where they stand in it.
#[derive(Debug, Default)]
pub(crate) struct Drawing {
    pub records: Vec<u8>,
    /// Each object's kind, and how many are shapes and form controls.
    pub objects: HashMap<usize, u16>,
    pub holds: Lost,
    /// The controls that can be read.
    pub controls: HashMap<usize, Control>,
    pub texts: HashMap<usize, Text>,
}

impl Drawing {
    /// An object of this kind comes after what there is of the drawing.
    pub fn object(&mut self, kind: u16) {
        self.objects.insert(self.records.len(), kind);
        self.holds.shapes += u32::from(is_shape(kind));
        self.holds.controls += u32::from(matches!(kind, 0x07 | 0x0B..=0x14));
    }

    pub fn add(&mut self, parts: &[&[u8]]) {
        for part in parts {
            if self.records.len() < MAX_DRAWING {
                self.records.extend(*part);
            }
        }
    }

    /// A drawing too long for its record goes on in `Continue` ones, which may come after an
    /// object, or a text, and not only after itself.
    pub fn go_on(&mut self, parts: &[&[u8]]) {
        if u32_at(&self.records, 4).is_some_and(|len| self.records.len() < len as usize + 8) {
            self.add(parts);
        }
    }
}

/// The fonts and colours of the workbook.
pub(crate) struct Look<'a> {
    pub fonts: &'a [Font],
    pub palette: &'a [u32],
}

impl Look<'_> {
    /// The font 4 is never written, so those after it are one before.
    fn font(&self, number: u16) -> Option<&Font> {
        self.fonts.get(usize::from(if number > 4 { number - 1 } else { number }))
    }
}

/// A box, in pixels of the sheet or in the units of a group.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Area {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Where the units of a group are on the sheet.
#[derive(Clone, Copy)]
struct Group {
    units: Area,
    place: Area,
}

impl Group {
    fn put(&self, a: Area) -> Area {
        let scale = |to: f64, from: f64| if from == 0.0 { 1.0 } else { to / from };
        let (sx, sy) = (scale(self.place.w, self.units.w), scale(self.place.h, self.units.h));
        Area { x: self.place.x + (a.x - self.units.x) * sx, y: self.place.y + (a.y - self.units.y) * sy, w: a.w * sx, h: a.h * sy }
    }
}

/// One shape as the file has it.
#[derive(Default)]
struct Found<'a> {
    kind: u16,
    flags: u32,
    /// The properties: a value, or the bytes some have after the list.
    values: HashMap<u16, u32>,
    bytes: HashMap<u16, &'a [u8]>,
    /// Whether it stays where it is when its cells move, and as it is when they change size.
    fixed: u16,
    /// The cells it is on, or its box in its group.
    cells: Option<[u16; 8]>,
    /// Its corners over a chart, in four thousandths of it.
    over: Option<[i32; 4]>,
    inside: Option<Area>,
    /// The units of the group it opens.
    units: Option<Area>,
    object: Option<u16>,
    object_at: Option<usize>,
    text: Option<&'a Text>,
}

/// Lines, rectangles, ovals, arcs, text boxes, figures and the newer shapes.
fn is_shape(object: u16) -> bool {
    matches!(object, 0x01..=0x04 | 0x06 | 0x09 | 0x1E)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16_at(b, at)?) | u32::from(u16_at(b, at + 2)?) << 16)
}

/// The records of `b`, which stands at `at` in the drawing: version and instance, type, content
/// and where the content starts.
fn children(b: &[u8], at: usize) -> impl Iterator<Item = (u16, u16, &[u8], usize)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let (kind, id, len) = (u16_at(b, next)?, u16_at(b, next + 2)?, u32_at(b, next + 4)? as usize);
        let start = next + 8;
        let body = b.get(start..start.checked_add(len)?.min(b.len()))?;
        next = start + body.len();
        Some((kind, id, body, at + start))
    })
}

/// Four signed numbers: left, top, right and bottom.
fn area(b: &[u8]) -> Option<Area> {
    let n = |i: usize| u32_at(b, i * 4).map(|v| f64::from(v as i32));
    let (l, t, r, b) = (n(0)?, n(1)?, n(2)?, n(3)?);
    Some(Area { x: l, y: t, w: r - l, h: b - t })
}

fn found<'a>(body: &'a [u8], at: usize, d: &'a Drawing) -> Found<'a> {
    let mut f = Found::default();
    for (kind, id, body, at) in children(body, at) {
        match id {
            0xF009 => f.units = area(body),
            0xF00A => (f.kind, f.flags) = (kind >> 4, u32_at(body, 4).unwrap_or(0)),
            0xF00B | 0xF122 => properties(body, usize::from(kind >> 4), &mut f),
            0xF00F => f.inside = area(body),
            0xF010 => {
                let mut v = [0u16; 8];
                let all = v.iter_mut().enumerate().all(|(i, slot)| u16_at(body, 2 + i * 2).map(|n| *slot = n).is_some());
                f.cells = all.then_some(v);
                f.fixed = u16_at(body, 0).unwrap_or(0);
                f.over = (body.len() == 18).then(|| [2, 6, 10, 14].map(|at| u32_at(body, at).map_or(0, |v| v as i32)));
            }
            0xF011 => {
                f.object = d.objects.get(&(at + body.len())).copied();
                f.object_at = Some(at + body.len());
            }
            0xF00D => f.text = d.texts.get(&(at + body.len())),
            _ => {}
        }
    }
    f
}

/// Six bytes each, then what the ones too long for that hold, in order.
fn properties<'a>(body: &'a [u8], count: usize, f: &mut Found<'a>) {
    let mut long = body.get(count * 6..).unwrap_or_default();
    for p in body.chunks_exact(6).take(count) {
        let (Some(id), Some(value)) = (u16_at(p, 0), u32_at(p, 2)) else { continue };
        if id & 0x8000 != 0 {
            // The length of a list may leave out its first six bytes, which say how many it has.
            let list = matches!(id & 0x3FFF, 0x0145 | 0x0146 | 0x0151 | 0x0152 | 0x0155..=0x0157 | 0x0197 | 0x01CF);
            let own = u16_at(long, 0).zip(u16_at(long, 4)).map(|(n, size)| u32::from(n) * u32::from(if size == 0xFFF0 { 4 } else { size }));
            let head = if list && value > 0 && own == Some(value) { 6 } else { 0 };
            let (bytes, rest) = long.split_at((value as usize).saturating_add(head).min(long.len()));
            f.bytes.insert(id & 0x3FFF, bytes);
            long = rest;
        } else {
            let slot = f.values.entry(id & 0x3FFF).or_insert(0);
            // The last of each group is yes or no for several things, only those its high half names.
            let told = if id & 0x3F == 0x3F { value >> 16 } else { u32::MAX };
            *slot = if told == u32::MAX { value } else { *slot & !told | value & told | *slot & 0xFFFF_0000 | value & 0xFFFF_0000 };
        }
    }
}

impl Found<'_> {
    fn value(&self, id: u16) -> Option<u32> {
        self.values.get(&id).copied()
    }

    fn signed(&self, id: u16) -> Option<i32> {
        self.value(id).map(|v| v as i32)
    }

    /// A yes or no: the high half of the value says which bits of the low one count.
    fn flag(&self, id: u16, bit: u32, default: bool) -> bool {
        self.value(id).filter(|v| v & (bit << 16) != 0).map_or(default, |v| v & bit != 0)
    }

    fn string(&self, id: u16) -> Option<String> {
        let units: Vec<u16> = self.bytes.get(&id)?.chunks_exact(2).filter_map(|b| u16_at(b, 0)).take_while(|u| *u != 0).collect();
        Some(clean(&String::from_utf16_lossy(&units))).filter(|s| !s.is_empty())
    }

    /// How its box of `area` is before it turns: the file has the one it takes then, for one that
    /// lies on its side.
    fn size(&self, area: Area) -> (f64, f64) {
        let (w, h) = (area.w.abs().min(1e7), area.h.abs().min(1e7));
        if (45.0..135.0).contains(&(self.turn() % 180.0)) { (h, w) } else { (w, h) }
    }

    /// How it is turned and flipped, as the attributes of an `a:xfrm`.
    fn turns(&self) -> Vec<(&'static str, String)> {
        let turn = (self.turn() != 0.0).then(|| ("rot", format!("{}", (self.turn() * 60_000.0).round() as i64)));
        let flips = [(0x40, "flipH"), (0x80, "flipV")].into_iter().filter(|(bit, _)| self.flags & bit != 0);
        turn.into_iter().chain(flips.map(|(_, name)| (name, "1".into()))).collect()
    }

    /// Degrees with the clock.
    fn turn(&self) -> f64 {
        self.signed(0x0004).map_or(0.0, |v| f64::from(v) / 65536.0).rem_euclid(360.0)
    }
}

/// Without what XML has no way to say.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

/// Puts the shapes of `d` in the sheet, and its objects in their order. Gives how many shapes
/// and controls could not be read, and its charts: the place of their object in the drawing, the id
/// each has got and where it goes. `next` is the last object id taken: they grow from the lowest
/// object to the topmost.
pub(crate) fn read(d: &Drawing, look: &Look<'_>, blips: &Blips, sheet: &mut Sheet, next: &mut u32) -> (Lost, Vec<(usize, u32, Anchor)>) {
    let mut reader = Reader::new(d, look, sheet, next);
    reader.blips = Some(blips);
    reader.level(&d.records, 0, None, 0);
    let charts = reader.charts;
    let lost = Lost {
        shapes: d.holds.shapes.saturating_sub(sheet.shapes.len() as u32),
        controls: d.holds.controls.saturating_sub((sheet.controls.len() + sheet.kept_objects.len()) as u32),
    };
    (lost, charts)
}

/// The shapes drawn over a chart of this size in pixels, as the part an `.xlsx` has for them, and
/// how many are in it.
pub(crate) fn over_chart(d: &Drawing, look: &Look<'_>, size: (f64, f64)) -> Option<(String, u32)> {
    let (mut sheet, mut next) = (Sheet::new(String::new()), 0);
    let (sheet, next) = (&mut sheet, &mut next);
    let mut reader = Reader::new(d, look, sheet, next);
    reader.chart = Some(size);
    reader.level(&d.records, 0, None, 0);
    (!reader.drawn.is_empty()).then(|| (user_shapes(&reader.drawn, size), reader.drawn.len() as u32))
}

/// The part with the shapes drawn over a chart of this size, each with its box there.
pub(crate) fn user_shapes(drawn: &[(String, Area)], size: (f64, f64)) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<c:userShapes xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:cdr=\"http://schemas.openxmlformats.org/drawingml/2006/chartDrawing\">",
    );
    for (n, (xml, a)) in (2..).zip(drawn) {
        let corner = |x: f64, y: f64| format!("<cdr:x>{:.5}</cdr:x><cdr:y>{:.5}</cdr:y>", (x / size.0).clamp(0.0, 1.0), (y / size.1).clamp(0.0, 1.0));
        let (from, to) = (corner(a.x.min(a.x + a.w), a.y.min(a.y + a.h)), corner(a.x.max(a.x + a.w), a.y.max(a.y + a.h)));
        // Nothing inside of the text looks like a tag, so these are all of them.
        let xml = xml.replace("<xdr:", "<cdr:").replace("</xdr:", "</cdr:").replacen(" id=\"0\"", &format!(" id=\"{n}\""), 1);
        let _ = write!(s, "<cdr:relSizeAnchor><cdr:from>{from}</cdr:from><cdr:to>{to}</cdr:to>{xml}</cdr:relSizeAnchor>");
    }
    s + "</c:userShapes>"
}

struct Reader<'a> {
    d: &'a Drawing,
    look: &'a Look<'a>,
    blips: Option<&'a Blips>,
    /// Where the columns and the rows of the sheet are.
    lines: (LineIndex, LineIndex),
    sheet: &'a mut Sheet,
    next: &'a mut u32,
    left: usize,
    charts: Vec<(usize, u32, Anchor)>,
    /// The size of the chart the drawing is over, and what is drawn on it.
    chart: Option<(f64, f64)>,
    drawn: Vec<(String, Area)>,
}

impl<'a> Reader<'a> {
    fn new(d: &'a Drawing, look: &'a Look<'a>, sheet: &'a mut Sheet, next: &'a mut u32) -> Self {
        let cols = LineIndex::new(&sheet.cols, sheet.default_col_width, MAX_COLS);
        let rows = LineIndex::new(&sheet.rows, sheet.default_row_height, MAX_ROWS);
        Reader { d, look, blips: None, lines: (cols, rows), sheet, next, left: MAX_SHAPES, charts: vec![], chart: None, drawn: vec![] }
    }

    fn level(&mut self, records: &[u8], at: usize, group: Option<Group>, depth: usize) {
        for (kind, id, body, at) in children(records, at) {
            match id {
                0xF004 => self.shape(body, at, group),
                // A group: its first shape says where it is.
                0xF003 if depth < MAX_DEPTH => {
                    let first = children(body, at).next().filter(|(_, id, ..)| *id == 0xF004);
                    let own = first.map(|(_, _, body, at)| found(body, at, self.d));
                    let place = own.as_ref().and_then(|f| self.place(f, group));
                    let inside = own.as_ref().and_then(|f| f.units).zip(place).map(|(units, place)| Group { units, place });
                    self.level(body, at, inside, depth + 1);
                }
                _ if kind & 0x0F == 0x0F && depth < MAX_DEPTH => self.level(body, at, group, depth + 1),
                _ => {}
            }
        }
    }

    /// Where a shape is, in pixels.
    fn place(&self, f: &Found<'_>, group: Option<Group>) -> Option<Area> {
        if let Some(inside) = f.inside {
            return Some(group?.put(inside));
        }
        if let Some((w, h)) = self.chart {
            let [l, t, r, b] = f.over?.map(|v| f64::from(v) / 4000.0);
            return Some(Area { x: l * w, y: t * h, w: (r - l) * w, h: (b - t) * h });
        }
        let [col1, dx1, row1, dy1, col2, dx2, row2, dy2] = f.cells?;
        // How far into its column, or its row, a corner is.
        let at = |lines: &LineIndex, line: u16, part: u16, of: f64| {
            let start = lines.start(line.into());
            start + (lines.start(u32::from(line) + 1) - start) * (f64::from(part) / of).min(1.0)
        };
        let x = |col: u16, part: u16| at(&self.lines.0, col.min(255), part, 1024.0);
        let y = |row: u16, part: u16| at(&self.lines.1, row, part, 256.0);
        let (x1, y1) = (x(col1, dx1), y(row1, dy1));
        Some(Area { x: x1, y: y1, w: x(col2, dx2) - x1, h: y(row2, dy2) - y1 })
    }

    fn shape(&mut self, body: &[u8], at: usize, group: Option<Group>) {
        let f = found(body, at, self.d);
        // A group itself, the sheet's own, a deleted one or the background.
        if f.flags & 0x040D != 0 {
            return;
        }
        if f.object == Some(0x08) || f.kind == 75 {
            self.image(&f, group);
            return;
        }
        if f.object == Some(0x05)
            && let Some(at) = f.object_at
            && let Some(area) = self.place(&f, group)
        {
            *self.next += 1;
            self.charts.push((at, *self.next, self.anchor(&f, area)));
        }
        if self.chart.is_none()
            && self.left > 0
            && let Some(c) = f.object_at.and_then(|at| self.d.controls.get(&at))
            && !f.flag(0x03BF, 0x02, false)
            && let Some(area) = self.place(&f, group)
        {
            self.control(&f, c, self.anchor(&f, area));
        }
        if !f.object.is_some_and(is_shape) {
            return;
        }
        let area = self.place(&f, group).filter(|_| self.left > 0 && f.kind != 201 && !f.flag(0x03BF, 0x02, false));
        if self.chart.is_some() {
            if let Some(area) = area
                && let Some(xml) = self.xml(&f, area)
            {
                self.left -= 1;
                self.drawn.push((xml, area));
            }
            return;
        }
        let made = area.and_then(|area| self.made(&f, area));
        let Some(shape) = made else { return };
        self.left -= 1;
        *self.next += 1;
        self.sheet.shapes.push(Shape { id: *self.next, ..shape });
    }

    /// Puts a form control in the sheet, if it is one that can be shown.
    fn control(&mut self, f: &Found<'_>, c: &Control, anchor: Anchor) {
        let text = f.text.map(|t| clean(&t.text).split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let text: String = text.chars().take(1_024).collect();
        let whole = |kind| FormControl {
            kind,
            anchor,
            name: f.string(0x0380).unwrap_or_default().chars().take(255).collect(),
            link: c.link.clone(),
            print: c.print,
            locked: c.locked,
            ..FormControl::default()
        };
        let control = match f.object {
            Some(0x07) => FormControl { text, ..whole(ControlKind::Button) },
            Some(kind @ (0x10 | 0x11)) => {
                let [value, min, max, step, page] = c.numbers;
                if min >= max || max > CONTROL_MAX {
                    return;
                }
                let step = step.clamp(1, max - min);
                let slider = FormControl {
                    min,
                    max,
                    step,
                    page: page.max(step),
                    horizontal: kind == 0x10 || c.horizontal,
                    ..whole(if kind == 0x10 { ControlKind::Spin } else { ControlKind::Slider })
                };
                FormControl { value: slider.snap(f64::from(value)), ..slider }
            }
            Some(kind) => {
                let kind = match kind {
                    0x0B => KeptControlKind::CheckBox,
                    0x0C => KeptControlKind::Radio,
                    0x0E => KeptControlKind::Label,
                    0x12 => KeptControlKind::List,
                    0x13 => KeptControlKind::GroupBox,
                    0x14 => KeptControlKind::DropDown,
                    _ => return,
                };
                let font = f.text.and_then(|t| self.look.font(t.runs.first()?.1));
                let control = KeptControl {
                    kind,
                    text,
                    font: font.map(|f| f.name.to_string()).filter(|n| !n.is_empty()),
                    size: font.map_or(8.0, |f| f.size as f32),
                    color: font.map(|f| f.color).filter(|c| matches!(c, Color::Rgb(_))),
                    align: match f.text.map(|t| t.flags >> 1 & 7) {
                        Some(2) => ShapeTextAlign::Center,
                        Some(3) => ShapeTextAlign::Right,
                        _ => ShapeTextAlign::Left,
                    },
                    link: c.link.clone(),
                    items: c.items.clone(),
                    state: c.state.into(),
                    top: if matches!(kind, KeptControlKind::List | KeptControlKind::DropDown) { c.numbers[0] } else { 0 },
                    first: c.first,
                };
                self.left -= 1;
                self.sheet.kept_objects.push(KeptObject {
                    element: KeptObject::NEW,
                    anchor,
                    read: anchor,
                    parts: vec![],
                    over: true,
                    print: c.print,
                    control: Some(Box::new(control)),
                    slicer: None,
                });
                return;
            }
            None => return,
        };
        self.left -= 1;
        *self.next += 1;
        self.sheet.controls.push(FormControl { id: *self.next, ..control });
    }

    fn anchor(&self, f: &Found<'_>, area: Area) -> Anchor {
        // Where it starts, for one that a flip of its group turned inside out.
        let (x, y) = (area.x.min(area.x + area.w).max(0.0), area.y.min(area.y + area.h).max(0.0));
        // The cell the file says, as one that is hidden starts where the next does.
        let own = f.cells.map(|[col, _, row, ..]| (u32::from(col.min(255)), u32::from(row)));
        let own = own.filter(|(col, row)| self.lines.0.start(*col) <= x && self.lines.1.start(*row) <= y && area.w >= 0.0 && area.h >= 0.0);
        let (col, row) = own.unwrap_or_else(|| (self.lines.0.at(x), self.lines.1.at(y)));
        Anchor {
            cell: CellRef::new(row, col),
            dx: (x - self.lines.0.start(col)) as f32,
            dy: (y - self.lines.1.start(row)) as f32,
            width: area.w.abs().min(1e7) as f32,
            height: area.h.abs().min(1e7) as f32,
            mode: match f.fixed & 3 {
                0 => AnchorMode::MoveAndSize,
                2 => AnchorMode::MoveOnly,
                _ => AnchorMode::Absolute,
            },
        }
    }

    fn xml(&self, f: &Found<'_>, area: Area) -> Option<String> {
        xml(f, f.size(area), self.look)
    }

    /// Puts a picture in the sheet, with what is cut from its sides and how it is turned.
    fn image(&mut self, f: &Found<'_>, group: Option<Group>) {
        let data = f.value(0x0104).zip(self.blips).and_then(|(number, blips)| blips.get(number));
        let Some(((data, mime), area)) = data.zip(self.place(f, group)) else { return };
        if self.sheet.images.len() >= MAX_PICTURES {
            return;
        }
        *self.next += 1;
        let anchor = self.anchor(f, area);
        let anchor = Anchor { width: anchor.width.max(1.0), height: anchor.height.max(1.0), ..anchor };
        let alt = f.string(0x0381).unwrap_or_default();
        let mut image = Image { id: *self.next, anchor, data, mime: mime.into(), alt, source: Default::default() };
        // Left, top, right and bottom, in thousandths of a percent.
        let crop = [0x0102, 0x0100, 0x0103, 0x0101].map(|side| f.signed(side).map_or(0, |v| (f64::from(v) / 65536.0 * 100_000.0).round() as i64));
        let turns = f.turns();
        if crop != [0; 4] || !turns.is_empty() {
            image.source = Keeper::framed(&image, &Looks { crop, turns, ..Looks::default() }, f.size(area));
        }
        self.sheet.images.push(image);
    }

    fn made(&self, f: &Found<'_>, area: Area) -> Option<Shape> {
        let (xml, anchor) = (self.xml(f, area)?, self.anchor(f, area));
        let object = shape_of(&xml, anchor)?;
        Some(Shape { source: Keeper::made(&xml, &object, None), ..object })
    }
}

/// The DrawingML of a shape of `size` pixels.
fn xml(f: &Found<'_>, size: (f64, f64), look: &Look<'_>) -> Option<String> {
    let emu = |v: f64| (v * EMU_PER_PX).round() as i64;
    let straight = matches!(f.kind, 20 | 32..=40);
    let letters = f.string(0x00C0).filter(|_| matches!(f.kind, 24..=31 | 136..=175));
    let name = f.string(0x0380).unwrap_or_else(|| "Shape".into());
    let mut s = String::new();
    let alt = f.string(0x0381).map(|d| format!(" descr=\"{}\"", esc_attr(&d))).unwrap_or_default();
    let text_box = if f.kind == 202 || f.object == Some(0x06) && f.kind <= 1 { " txBox=\"1\"" } else { "" };
    write!(
        s,
        "<xdr:sp macro=\"\" textlink=\"\"><xdr:nvSpPr><xdr:cNvPr id=\"0\" name=\"{}\"{alt}/><xdr:cNvSpPr{text_box}/></xdr:nvSpPr><xdr:spPr>",
        esc_attr(&name)
    )
    .ok()?;
    let flips: String = f.turns().iter().map(|(name, value)| format!(" {name}=\"{value}\"")).collect();
    write!(s, "<a:xfrm{flips}><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>", emu(size.0), emu(size.1)).ok()?;
    match f.bytes.get(&0x0145).filter(|_| f.kind == 0 || f.kind == 100) {
        Some(points) => s.push_str(&figure(f, points)?),
        None => write!(s, "<a:prstGeom prst=\"{}\"><a:avLst>{}</a:avLst></a:prstGeom>", preset(f.kind), adjusted(f, size)).ok()?,
    }
    s.push_str(&if letters.is_some() { "<a:noFill/>".into() } else { fill(f, straight, look) });
    s.push_str(&outline(f, letters.is_some(), look));
    if f.flag(0x023F, 0x02, false) {
        let away = |id: u16| f64::from(f.signed(id).unwrap_or(25_400));
        let (dx, dy) = (away(0x0205), away(0x0206));
        let opacity = f.value(0x0204).map_or(1.0, |v| f64::from(v) / 65536.0);
        write!(
            s,
            "<a:effectLst><a:outerShdw dist=\"{}\" dir=\"{}\" algn=\"tl\" rotWithShape=\"0\">{}</a:outerShdw></a:effectLst>",
            dx.hypot(dy).round() as i64,
            (dy.atan2(dx).to_degrees().rem_euclid(360.0) * 60_000.0).round() as i64,
            color(f.value(0x0201).unwrap_or(0x0080_8080), look, opacity)
        )
        .ok()?;
    }
    s.push_str("</xdr:spPr>");
    match (letters, f.text) {
        (Some(text), _) => decorative(&mut s, &text, f, size, look),
        (None, Some(text)) if !text.text.is_empty() => written(&mut s, text, f, look),
        _ if !straight => s.push_str("<xdr:txBody><a:bodyPr/><a:lstStyle/><a:p/></xdr:txBody>"),
        _ => {}
    }
    s.push_str("</xdr:sp>");
    Some(s)
}

fn color(value: u32, look: &Look<'_>, opacity: f64) -> String {
    let low = value & 0xFFFF;
    let rgb = match value >> 24 {
        // One of the workbook's, or of the system's: text and window.
        0x08 => match low {
            0x41 => 0xFF_FFFF,
            _ => look.palette.get(low as usize).copied().unwrap_or(0),
        },
        // Those of Windows, as they come: buttons and menus, selection, title, shade, tips, window.
        0x10 => match low & 0xFF {
            0 | 2 | 16 => 0xF0_F0F0,
            3 => 0x00_78D7,
            4 | 7 | 17 => 0xFF_FFFF,
            6 => 0x99_B4D1,
            8 => 0xA0_A0A0,
            10 => 0x6D_6D6D,
            11 => 0xBF_CDDB,
            13 => 0xFF_FFE1,
            18 => 0x64_6464,
            19 => 0xE3_E3E3,
            _ => 0,
        },
        _ => (value & 0xFF) << 16 | value & 0xFF00 | value >> 16 & 0xFF,
    };
    let alpha = if opacity < 0.999 { format!("<a:alpha val=\"{}\"/>", (opacity.clamp(0.0, 1.0) * 100_000.0).round() as i64) } else { String::new() };
    format!("<a:srgbClr val=\"{rgb:06X}\">{alpha}</a:srgbClr>")
}

fn fill(f: &Found<'_>, straight: bool, look: &Look<'_>) -> String {
    if straight || !f.flag(0x01BF, 0x10, true) {
        return "<a:noFill/>".into();
    }
    let share = |id: u16| f.value(id).map_or(1.0, |v| f64::from(v) / 65536.0);
    let front = color(f.value(0x0181).unwrap_or(0xFF_FFFF), look, share(0x0182));
    let back = || {
        // A shade of the first colour, darker or lighter by an amount in the third byte.
        let value = f.value(0x0183).unwrap_or(0xFF_FFFF);
        if value & 0xFF00_00F0 == 0x1000_00F0 {
            let part = f64::from(value >> 16 & 0xFF) / 255.0;
            let base = color(f.value(0x0181).unwrap_or(0xFF_FFFF), look, 1.0);
            let hex = base.split('"').nth(1).and_then(|h| u32::from_str_radix(h, 16).ok()).unwrap_or(0);
            let lighter = value >> 8 & 0x0F == 2;
            let mixed = [16, 8, 0].map(|shift| {
                let c = f64::from(hex >> shift & 0xFF);
                let c = if lighter { 255.0 - (255.0 - c) * part } else { c * part };
                (c.round() as u32) << shift
            });
            format!("<a:srgbClr val=\"{:06X}\"/>", mixed.iter().sum::<u32>())
        } else {
            color(value, look, share(0x0184))
        }
    };
    match f.value(0x0180).unwrap_or(0) {
        // From one colour to the other and, half way, back.
        4..=7 => {
            let focus = f64::from(f.signed(0x018C).unwrap_or(0)) / 100.0;
            let (from, to) = if focus < 0.0 { (front, back()) } else { (back(), front) };
            let focus = focus.abs().min(1.0);
            let stop = |at: f64, c: &str| format!("<a:gs pos=\"{}\">{c}</a:gs>", (at * 100_000.0).round() as i64);
            let stops = if (0.01..0.99).contains(&focus) {
                [stop(0.0, &from), stop(focus, &to), stop(1.0, &from)].concat()
            } else if focus < 0.01 {
                [stop(0.0, &to), stop(1.0, &from)].concat()
            } else {
                [stop(0.0, &from), stop(1.0, &to)].concat()
            };
            let angle = f64::from(f.signed(0x018B).unwrap_or(0)) / 65536.0;
            let angle = (90.0 - angle).rem_euclid(360.0);
            format!(
                "<a:gradFill rotWithShape=\"1\"><a:gsLst>{stops}</a:gsLst><a:lin ang=\"{}\" scaled=\"1\"/></a:gradFill>",
                (angle * 60_000.0).round() as i64
            )
        }
        _ => format!("<a:solidFill>{front}</a:solidFill>"),
    }
}

/// The fill that the properties of an Office drawing say, as a chart keeps the ones its own records
/// have no place for. `None` when it is of one colour.
pub(crate) fn gradient(records: &[u8], look: &Look<'_>) -> Option<String> {
    let mut f = Found::default();
    for (kind, id, body, _) in children(records, 0) {
        if matches!(id, 0xF00B | 0xF122) {
            properties(body, usize::from(kind >> 4), &mut f);
        }
    }
    // Excel 2007 and later say here the colour of a plain one, as the older record has only those of
    // the palette.
    let plain = f.value(0x0180) == Some(0) && f.value(0x0181).is_some_and(|c| matches!(c >> 24, 0 | 2)) && f.flag(0x01BF, 0x10, true);
    (plain || matches!(f.value(0x0180), Some(4..=7))).then(|| fill(&f, false, look))
}

/// A pattern of two colours.
pub(crate) fn pattern(preset: &str, front: u32, back: u32) -> String {
    format!(
        "<a:pattFill prst=\"{preset}\"><a:fgClr><a:srgbClr val=\"{front:06X}\"/></a:fgClr><a:bgClr><a:srgbClr val=\"{back:06X}\"/></a:bgClr></a:pattFill>"
    )
}

fn outline(f: &Found<'_>, letters: bool, look: &Look<'_>) -> String {
    if letters || !f.flag(0x01FF, 0x08, true) {
        return "<a:ln><a:noFill/></a:ln>".into();
    }
    let compound = match f.value(0x01CD) {
        Some(1) => " cmpd=\"dbl\"",
        Some(2) => " cmpd=\"thickThin\"",
        Some(3) => " cmpd=\"thinThick\"",
        Some(4) => " cmpd=\"tri\"",
        _ => "",
    };
    let opacity = f.value(0x01C1).map_or(1.0, |v| f64::from(v) / 65536.0);
    let mut s = format!(
        "<a:ln w=\"{}\"{compound}><a:solidFill>{}</a:solidFill>",
        f.value(0x01CB).unwrap_or(9525).min(20_116_800),
        color(f.value(0x01C0).unwrap_or(0), look, opacity)
    );
    let dash = match f.value(0x01CE) {
        Some(1) => "sysDash",
        Some(2) => "sysDot",
        Some(3) => "sysDashDot",
        Some(4) => "sysDashDotDot",
        Some(5) => "dot",
        Some(6) => "dash",
        Some(7) => "lgDash",
        Some(8) => "dashDot",
        Some(9) => "lgDashDot",
        Some(10) => "lgDashDotDot",
        _ => "",
    };
    if !dash.is_empty() {
        s.push_str(&format!("<a:prstDash val=\"{dash}\"/>"));
    }
    for (tag, head, width, length) in [("headEnd", 0x01D0, 0x01D2, 0x01D3), ("tailEnd", 0x01D1, 0x01D4, 0x01D5)] {
        let head = match f.value(head) {
            Some(1) => "triangle",
            Some(2) => "stealth",
            Some(3) => "diamond",
            Some(4) => "oval",
            Some(5) => "arrow",
            _ => continue,
        };
        let size = |id: u16| match f.value(id) {
            Some(0) => "sm",
            Some(2) => "lg",
            _ => "med",
        };
        s.push_str(&format!("<a:{tag} type=\"{head}\" w=\"{}\" len=\"{}\"/>", size(width), size(length)));
    }
    s + "</a:ln>"
}

/// The text of WordArt: its letters fill the box.
fn decorative(s: &mut String, text: &str, f: &Found<'_>, size: (f64, f64), look: &Look<'_>) {
    let lines: Vec<&str> = text.split(['\n', '\r']).collect();
    let height = (size.1 * 0.75 / lines.len().max(1) as f64 / 1.2).clamp(1.0, 400.0);
    s.push_str("<xdr:txBody><a:bodyPr wrap=\"none\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\" anchor=\"ctr\"/><a:lstStyle/>");
    let font = f.string(0x00C5).map(|n| format!("<a:latin typeface=\"{}\"/>", esc_attr(&n))).unwrap_or_default();
    for line in lines {
        let _ = write!(
            s,
            "<a:p><a:pPr algn=\"ctr\"/><a:r><a:rPr lang=\"en-US\" sz=\"{}\"><a:solidFill>{}</a:solidFill>{font}</a:rPr><a:t>{}</a:t></a:r></a:p>",
            (height * 100.0).round() as i64,
            color(f.value(0x0181).unwrap_or(0), look, 1.0),
            esc(line)
        );
    }
    s.push_str("</xdr:txBody>");
}

fn written(s: &mut String, t: &Text, f: &Found<'_>, look: &Look<'_>) {
    let (across, down) = (t.flags >> 1 & 7, t.flags >> 4 & 7);
    let mut body = String::new();
    if f.flag(0x00BF, 0x08, false) {
        // Automatic margins: the narrow ones Excel has always had, only on the sides the text is by.
        let side = |by: bool, inset: i32| if by { inset } else { 0 };
        let (l, r) = (side(across != 3, 27_432), side(matches!(across, 2..=4), 27_432));
        let (t, b) = (side(down != 3, 22_860), side(matches!(down, 2..=4), 22_860));
        body.push_str(&format!(" lIns=\"{l}\" tIns=\"{t}\" rIns=\"{r}\" bIns=\"{b}\""));
    } else {
        for (id, name, usual) in [(0x0081, "lIns", 91_440), (0x0082, "tIns", 45_720), (0x0083, "rIns", 91_440), (0x0084, "bIns", 45_720)] {
            if let Some(inset) = f.signed(id).filter(|v| *v != usual) {
                body.push_str(&format!(" {name}=\"{inset}\""));
            }
        }
    }
    if f.value(0x0085) == Some(2) {
        body.push_str(" wrap=\"none\"");
    }
    match f.value(0x0088) {
        Some(1 | 3) => body.push_str(" vert=\"vert\""),
        Some(2) => body.push_str(" vert=\"vert270\""),
        _ => {}
    }
    let align = match across {
        2 => "ctr",
        3 => "r",
        4 => "just",
        _ => "l",
    };
    let anchor = match down {
        2 => "ctr",
        3 => "b",
        _ => "t",
    };
    s.push_str(&format!("<xdr:txBody><a:bodyPr vertOverflow=\"clip\"{body} anchor=\"{anchor}\"/><a:lstStyle/><a:p><a:pPr algn=\"{align}\"/>"));
    let units: Vec<u16> = t.text.encode_utf16().collect();
    let mut starts: Vec<(usize, u16)> = t.runs.iter().map(|(at, font)| (usize::from(*at), *font)).filter(|(at, _)| *at < units.len()).collect();
    if starts.first().is_none_or(|(at, _)| *at > 0) {
        starts.insert(0, (0, 0));
    }
    for (i, (at, font)) in starts.iter().enumerate() {
        let to = starts.get(i + 1).map_or(units.len(), |(next, _)| *next);
        let part = String::from_utf16_lossy(units.get(*at..to).unwrap_or_default()).replace("\r\n", "\n").replace('\r', "\n");
        let look = look.font(*font).map(run).unwrap_or_else(|| "<a:rPr lang=\"en-US\"/>".into());
        for (n, line) in clean(&part).split('\n').enumerate() {
            if n > 0 {
                s.push_str(&format!("</a:p><a:p><a:pPr algn=\"{align}\"/>"));
            }
            if !line.is_empty() {
                s.push_str(&format!("<a:r>{look}<a:t>{}</a:t></a:r>", esc(line)));
            }
        }
    }
    s.push_str("</a:p></xdr:txBody>");
}

fn run(font: &Font) -> String {
    let mut s = format!("<a:rPr lang=\"en-US\" sz=\"{}\"", (font.size.clamp(1.0, 4000.0) * 100.0).round() as i64);
    s.push_str(if font.bold { " b=\"1\"" } else { " b=\"0\"" });
    s.push_str(if font.italic { " i=\"1\"" } else { " i=\"0\"" });
    s.push_str(match font.underline {
        Underline::None => "",
        Underline::Double | Underline::DoubleAccounting => " u=\"dbl\"",
        _ => " u=\"sng\"",
    });
    if font.strike {
        s.push_str(" strike=\"sngStrike\"");
    }
    s.push('>');
    let rgb = if let Color::Rgb(rgb) = font.color { rgb } else { 0 };
    s.push_str(&format!("<a:solidFill><a:srgbClr val=\"{rgb:06X}\"/></a:solidFill>"));
    if !font.name.is_empty() {
        let name = esc_attr(&font.name);
        s.push_str(&format!("<a:latin typeface=\"{name}\"/><a:cs typeface=\"{name}\"/>"));
    }
    s + "</a:rPr>"
}

/// A figure drawn by hand: points, and what to do with them.
fn figure(f: &Found<'_>, points: &[u8]) -> Option<String> {
    let array = |b: &[u8]| Some((usize::from(u16_at(b, 0)?), u16_at(b, 4)?));
    let (count, size) = array(points)?;
    let long = size == 8;
    if count == 0 || count > MAX_POINTS || !matches!(size, 4 | 8 | 0xFFF0) {
        return None;
    }
    let (left, top) = (f.signed(0x0140).unwrap_or(0), f.signed(0x0141).unwrap_or(0));
    let (right, bottom) = (f.signed(0x0142).unwrap_or(21_600), f.signed(0x0143).unwrap_or(21_600));
    let data = points.get(6..)?;
    let point = |i: usize| -> Option<(i64, i64)> {
        let (x, y) = if long {
            (u32_at(data, i * 8)? as i32, u32_at(data, i * 8 + 4)? as i32)
        } else {
            (i32::from(u16_at(data, i * 4)? as i16), i32::from(u16_at(data, i * 4 + 2)? as i16))
        };
        // A larger one names a formula of the figure.
        Some((i64::from(x) - i64::from(left), i64::from(y) - i64::from(top)))
    };
    let mut path = String::new();
    let mut at = 0;
    let mut add = |path: &mut String, tag: &str, n: usize| -> Option<()> {
        path.push_str(&format!("<a:{tag}>"));
        for _ in 0..n {
            let (x, y) = point(at)?;
            path.push_str(&format!("<a:pt x=\"{x}\" y=\"{y}\"/>"));
            at += 1;
        }
        path.push_str(&format!("</a:{tag}>"));
        Some(())
    };
    let segments = f.bytes.get(&0x0146).copied().unwrap_or_default();
    let steps: Vec<u16> = (0..array(segments).map_or(0, |(n, _)| n)).filter_map(|i| u16_at(segments, 6 + i * 2)).collect();
    if steps.is_empty() {
        add(&mut path, "moveTo", 1)?;
        (1..count).try_for_each(|_| add(&mut path, "lnTo", 1))?;
    }
    let mut done = 0;
    let mut closed = false;
    for step in steps {
        let n = usize::from(step & 0x1FFF);
        done += if step >> 13 < 3 { n } else { 0 };
        if done > MAX_POINTS {
            return None;
        }
        match step >> 13 {
            0 => (0..n.max(1)).try_for_each(|_| add(&mut path, "lnTo", 1))?,
            1 => (0..n.max(1)).try_for_each(|_| add(&mut path, "cubicBezTo", 3))?,
            2 => add(&mut path, "moveTo", 1)?,
            3 => {
                closed = true;
                path.push_str("<a:close/>");
            }
            4 => break,
            // These only say how to draw what follows, and take no points; the ones before, arcs.
            5 if step >> 8 & 0x1F >= 0x0A => {}
            _ => return None,
        }
    }
    let (w, h) = (i64::from(right) - i64::from(left), i64::from(bottom) - i64::from(top));
    let open = if closed || f.flag(0x01BF, 0x10, false) { "" } else { " fill=\"none\"" };
    (w >= 0 && h >= 0).then(|| {
        format!(
            "<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l=\"0\" t=\"0\" r=\"r\" b=\"b\"/><a:pathLst><a:path w=\"{w}\" h=\"{h}\"{open}>{path}</a:path></a:pathLst></a:custGeom>"
        )
    })
}

/// The handles of the figures whose looks depend most on them; the others have their usual ones.
fn adjusted(f: &Found<'_>, (w, h): (f64, f64)) -> String {
    let unit = |id: u16, usual: i32| f64::from(f.signed(id).unwrap_or(usual)) / 21_600.0;
    let one = |name: &str, v: f64| format!("<a:gd name=\"{name}\" fmla=\"val {}\"/>", (v * 100_000.0).round() as i64);
    let small = w.min(h).max(1.0);
    match f.kind {
        2 | 21 | 185 | 186 => f.signed(0x0147).map(|_| one("adj", unit(0x0147, 3600))).unwrap_or_default(),
        // The place its tail points at.
        61..=63 | 106 => {
            let round = if f.kind == 62 { one("adj3", 0.166_67) } else { String::new() };
            one("adj1", unit(0x0147, 1350) - 0.5) + &one("adj2", unit(0x0148, 25_920) - 0.5) + &round
        }
        // How thick the shaft is, and how long the head.
        13 | 66..=68 | 94 => {
            let along = if matches!(f.kind, 67 | 68) { h } else { w };
            let head = match f.kind {
                66 | 68 => unit(0x0147, 5400),
                _ => 1.0 - unit(0x0147, 16_200),
            };
            one("adj1", 1.0 - 2.0 * unit(0x0148, 5400)) + &one("adj2", head * along / small)
        }
        69 | 70 => {
            let along = if f.kind == 70 { h } else { w };
            one("adj1", 1.0 - 2.0 * unit(0x0148, 5400)) + &one("adj2", unit(0x0147, 4320) * along / small)
        }
        _ => String::new(),
    }
}

/// The DrawingML name of a kind of shape ([MS-ODRAW] 2.4.24, ECMA-376 20.1.10.56).
pub(crate) fn preset(kind: u16) -> &'static str {
    const FIRST: [&str; 135] = [
        "rect",
        "rect",
        "roundRect",
        "ellipse",
        "diamond",
        "triangle",
        "rtTriangle",
        "parallelogram",
        "trapezoid",
        "hexagon",
        "octagon",
        "plus",
        "star5",
        "rightArrow",
        "rightArrow",
        "homePlate",
        "cube",
        "wedgeRoundRectCallout",
        "star16",
        "arc",
        "line",
        "plaque",
        "can",
        "donut",
        "rect",
        "rect",
        "rect",
        "rect",
        "rect",
        "rect",
        "rect",
        "rect",
        "straightConnector1",
        "bentConnector2",
        "bentConnector3",
        "bentConnector4",
        "bentConnector5",
        "curvedConnector2",
        "curvedConnector3",
        "curvedConnector4",
        "curvedConnector5",
        "callout1",
        "callout2",
        "callout3",
        "accentCallout1",
        "accentCallout2",
        "accentCallout3",
        "borderCallout1",
        "borderCallout2",
        "borderCallout3",
        "accentBorderCallout1",
        "accentBorderCallout2",
        "accentBorderCallout3",
        "ribbon",
        "ribbon2",
        "chevron",
        "pentagon",
        "noSmoking",
        "star8",
        "star16",
        "star32",
        "wedgeRectCallout",
        "wedgeRoundRectCallout",
        "wedgeEllipseCallout",
        "wave",
        "foldedCorner",
        "leftArrow",
        "downArrow",
        "upArrow",
        "leftRightArrow",
        "upDownArrow",
        "irregularSeal1",
        "irregularSeal2",
        "lightningBolt",
        "heart",
        "rect",
        "quadArrow",
        "leftArrowCallout",
        "rightArrowCallout",
        "upArrowCallout",
        "downArrowCallout",
        "leftRightArrowCallout",
        "upDownArrowCallout",
        "quadArrowCallout",
        "bevel",
        "leftBracket",
        "rightBracket",
        "leftBrace",
        "rightBrace",
        "leftUpArrow",
        "bentUpArrow",
        "bentArrow",
        "star24",
        "stripedRightArrow",
        "notchedRightArrow",
        "blockArc",
        "smileyFace",
        "verticalScroll",
        "horizontalScroll",
        "circularArrow",
        "rect",
        "uturnArrow",
        "curvedRightArrow",
        "curvedLeftArrow",
        "curvedUpArrow",
        "curvedDownArrow",
        "cloudCallout",
        "ellipseRibbon",
        "ellipseRibbon2",
        "flowChartProcess",
        "flowChartDecision",
        "flowChartInputOutput",
        "flowChartPredefinedProcess",
        "flowChartInternalStorage",
        "flowChartDocument",
        "flowChartMultidocument",
        "flowChartTerminator",
        "flowChartPreparation",
        "flowChartManualInput",
        "flowChartManualOperation",
        "flowChartConnector",
        "flowChartPunchedCard",
        "flowChartPunchedTape",
        "flowChartSummingJunction",
        "flowChartOr",
        "flowChartCollate",
        "flowChartSort",
        "flowChartExtract",
        "flowChartMerge",
        "flowChartOfflineStorage",
        "flowChartOnlineStorage",
        "flowChartMagneticTape",
        "flowChartMagneticDisk",
        "flowChartMagneticDrum",
        "flowChartDisplay",
    ];
    const LAST: [&str; 27] = [
        "flowChartAlternateProcess",
        "flowChartOffpageConnector",
        "callout1",
        "accentCallout1",
        "borderCallout1",
        "accentBorderCallout1",
        "leftRightUpArrow",
        "sun",
        "moon",
        "bracketPair",
        "bracePair",
        "star4",
        "doubleWave",
        "actionButtonBlank",
        "actionButtonHome",
        "actionButtonHelp",
        "actionButtonInformation",
        "actionButtonForwardNext",
        "actionButtonBackPrevious",
        "actionButtonEnd",
        "actionButtonBeginning",
        "actionButtonReturn",
        "actionButtonDocument",
        "actionButtonSound",
        "actionButtonMovie",
        "rect",
        "rect",
    ];
    let kind = usize::from(kind);
    match kind {
        135 => "flowChartDelay",
        176.. => LAST.get(kind - 176).copied().unwrap_or("rect"),
        _ => FIRST.get(kind).copied().unwrap_or("rect"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_model::ShapeKind;

    fn record(kind: u16, id: u16, body: &[u8]) -> Vec<u8> {
        [&kind.to_le_bytes()[..], &id.to_le_bytes(), &(body.len() as u32).to_le_bytes(), body].concat()
    }

    fn numbers(all: &[i32]) -> Vec<u8> {
        all.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// Properties, with what the long ones hold.
    fn options(all: &[(u16, u32)], long: &[u8]) -> Vec<u8> {
        let list = all
            .iter()
            .flat_map(|(id, value)| [&id.to_le_bytes()[..], &value.to_le_bytes()].concat())
            .chain(long.iter().copied())
            .collect::<Vec<u8>>();
        record((all.len() as u16) << 4 | 3, 0xF00B, &list)
    }

    fn cells(v: [u16; 8]) -> Vec<u8> {
        record(0, 0xF010, &[2u16].into_iter().chain(v).flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>())
    }

    fn shape(kind: u16, flags: u32, rest: &[Vec<u8>]) -> Vec<u8> {
        let head = record(kind << 4 | 2, 0xF00A, &[1u32.to_le_bytes(), flags.to_le_bytes()].concat());
        [head, rest.concat()].concat()
    }

    /// The drawing of a sheet, each shape with its object's kind and its text.
    #[derive(Default)]
    struct Made(Drawing, Blips);

    impl Made {
        fn put(&mut self, content: Vec<u8>, kind: u16, text: Option<Text>) {
            // The object comes after the first of its two records, and the text after the second.
            let mut whole = record(0x0F, 0xF004, &[content, record(0, 0xF011, &[]), record(0, 0xF00D, &[])].concat());
            let end = whole.split_off(whole.len() - 8);
            self.0.records.extend(whole);
            self.0.object(kind);
            self.0.records.extend(end);
            if let Some(text) = text {
                self.0.texts.insert(self.0.records.len(), text);
            }
        }

        fn read(&self) -> (Sheet, u32) {
            let mut sheet = Sheet::new("Sheet1");
            let fonts = [Font { bold: true, ..Font::default() }, Font { name: "Arial".into(), color: Color::Rgb(0xFF), ..Font::default() }];
            let (lost, _) = read(&self.0, &Look { fonts: &fonts, palette: &[0, 0, 0xFF_0000] }, &self.1, &mut sheet, &mut 7);
            (sheet, lost.shapes)
        }
    }

    fn xml_of(s: &Shape) -> &str {
        &s.source.0.as_ref().unwrap().xml
    }

    #[test]
    fn shapes_keep_their_place_their_looks_and_their_text() {
        let mut d = Made::default();
        let looks = options(&[(0x0181, 0x0800_0002), (0x01C0, 0x00FF_0000), (0x01CB, 19_050), (0x01CE, 6)], &[]);
        d.put(
            shape(2, 0xA00, &[looks, cells([1, 512, 2, 128, 3, 0, 4, 0])]),
            0x02,
            Some(Text { text: "One\ntwo".into(), runs: vec![(0, 0), (4, 1)], flags: 0x24 }),
        );
        // No fill and no line; the second list says so of the line only.
        let tertiary = record(0x13, 0xF122, &[&0x01FFu16.to_le_bytes()[..], &0x0008_0000u32.to_le_bytes()].concat());
        d.put(
            shape(3, 0xA00, &[options(&[(0x01BF, 0x0010_0000), (0x01FF, 0x0001_0001)], &[]), tertiary, cells([0, 0, 0, 0, 1, 0, 1, 0])]),
            0x03,
            None,
        );
        // Hidden: counted.
        d.put(shape(1, 0xA00, &[options(&[(0x03BF, 0x0002_0002)], &[]), cells([0, 0, 0, 0, 1, 0, 1, 0])]), 0x02, None);
        let (sheet, lost) = d.read();
        assert_eq!((sheet.shapes.len(), lost), (2, 1));
        let first = &sheet.shapes[0];
        assert_eq!((first.id, first.kind, first.text.as_str()), (8, ShapeKind::RoundedRectangle, "One\ntwo"));
        assert_eq!((first.fill, first.line), (Color::Rgb(0xFF_0000), Color::Rgb(0xFF)));
        assert_eq!(first.anchor.cell, CellRef::new(2, 1));
        let half = (sheet.col_left(2) - sheet.col_left(1)) / 2.0;
        assert!((f64::from(first.anchor.dx) - half).abs() < 1.0);
        let xml = xml_of(first);
        for part in ["<a:ln w=\"19050\">", "<a:prstDash val=\"dash\"/>", "anchor=\"ctr\"", "<a:pPr algn=\"ctr\"/>", "typeface=\"Arial\"", "b=\"1\""] {
            assert!(xml.contains(part), "{part}: {xml}");
        }
        let second = xml_of(&sheet.shapes[1]);
        assert!(second.contains("</a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln>"), "{second}");
    }

    #[test]
    fn automatic_margins_are_narrow_and_only_where_the_text_is() {
        for (flags, inset) in [
            (0x12, "lIns=\"27432\" tIns=\"22860\" rIns=\"0\" bIns=\"0\""),
            (0x24, "lIns=\"27432\" tIns=\"22860\" rIns=\"27432\" bIns=\"22860\""),
            (0x36, "lIns=\"0\" tIns=\"0\" rIns=\"27432\" bIns=\"22860\""),
        ] {
            let mut made = Made::default();
            let content = shape(202, 0x0A00, &[options(&[(0x00BF, 0x0008_0008)], &[]), cells([1, 0, 1, 0, 3, 0, 4, 0])]);
            made.put(content, 6, Some(Text { text: "One".into(), runs: vec![(0, 0)], flags }));
            let (sheet, _) = made.read();
            assert!(xml_of(&sheet.shapes[0]).contains(inset), "{}", xml_of(&sheet.shapes[0]));
        }
    }

    #[test]
    fn shapes_of_a_group_go_where_it_puts_them() {
        let group = shape(0, 0x201, &[record(1, 0xF009, &numbers(&[0, 0, 100, 100])), cells([1, 0, 1, 0, 3, 0, 5, 0])]);
        let inside = shape(1, 0x202, &[record(0, 0xF00F, &numbers(&[50, 25, 100, 75]))]);
        let content = [record(0x0F, 0xF004, &group), record(0x0F, 0xF004, &[inside, record(0, 0xF011, &[])].concat())].concat();
        let mut d = Drawing { records: record(0x0F, 0xF003, &content), ..Drawing::default() };
        d.object(0x02);
        let (sheet, lost) = Made(d, Blips::default()).read();
        assert_eq!((sheet.shapes.len(), lost), (1, 0));
        let a = &sheet.shapes[0].anchor;
        assert_eq!((a.cell, a.dx, a.dy), (CellRef::new(2, 2), 0.0, 0.0));
        assert!((f64::from(a.height) - (sheet.row_top(4) - sheet.row_top(2))).abs() < 0.01);
    }

    #[test]
    fn a_freehand_figure_keeps_its_points() {
        // The lists' lengths leave out their first six bytes.
        let points: Vec<u8> = [4u16, 4, 0xFFF0, 0, 0, 10, 0, 10, 20, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let steps: Vec<u8> = [5u16, 5, 2, 0x4000, 0xAC00, 0x0003, 0x6001, 0x8000].iter().flat_map(|v| v.to_le_bytes()).collect();
        let looks = options(&[(0x0142, 10), (0x0143, 20), (0xC145, 16), (0xC146, 10)], &[points, steps].concat());
        let mut d = Made::default();
        d.put(shape(0, 0xA00, &[looks, cells([0, 0, 0, 0, 1, 0, 1, 0])]), 0x09, None);
        let (sheet, lost) = d.read();
        assert_eq!((sheet.shapes.len(), lost), (1, 0));
        let xml = xml_of(&sheet.shapes[0]);
        assert!(
            xml.contains("<a:path w=\"10\" h=\"20\"><a:moveTo><a:pt x=\"0\" y=\"0\"/></a:moveTo><a:lnTo><a:pt x=\"10\" y=\"0\"/></a:lnTo>"),
            "{xml}"
        );
        assert!(xml.contains("<a:lnTo><a:pt x=\"0\" y=\"0\"/></a:lnTo><a:close/></a:path>"), "{xml}");
    }

    #[test]
    fn a_long_drawing_goes_on_after_its_objects() {
        let whole = record(0x0F, 0xF002, &[7; 20]);
        let (first, rest) = whole.split_at(12);
        let mut d = Drawing::default();
        d.add(&[first]);
        d.go_on(&[rest]);
        d.go_on(&[&[1, 2]]);
        assert_eq!(d.records, whole);
    }

    #[test]
    fn damaged_drawings_are_read_as_far_as_they_go() {
        let mut d = Made::default();
        d.put(shape(1, 0xA00, &[options(&[(0xC145, u32::MAX), (0x0004, 0x7FFF_FFFF)], &[1]), cells([0, 0, 0, 0, 900, 0, 1, 0])]), 0x02, None);
        for cut in 0..d.0.records.len() {
            let drawing = Drawing { records: d.0.records[..cut].to_vec(), ..Drawing::default() };
            Made(drawing, Blips::default()).read();
        }
        assert_eq!(d.read().0.shapes.len(), 1);
    }

    #[test]
    fn a_picture_is_placed_in_its_group_as_it_is_cut_and_turned() {
        let mut d = Made::default();
        d.1.add(&[&crate::xls_blips::tests::group(&[(0x6E0, 0xF01E, b"\xFFfirst".to_vec()), (0x6E0, 0xF01E, b"\xFFsecond".to_vec())])]);
        d.1.find();
        d.put(shape(75, 0xA00, &[options(&[(0x4104, 2)], &[]), cells([1, 512, 2, 0, 3, 0, 4, 128])]), 0x08, None);
        // In a group of 100 by 100 units over A1:B10: cut by a quarter above and turned a quarter.
        let alone = d.0.records.len();
        let inner =
            shape(75, 0xA02, &[options(&[(0x0100, 0x4000), (0x4104, 1), (0x0004, 90 << 16)], &[]), record(0, 0xF00F, &numbers(&[50, 50, 100, 100]))]);
        d.put(inner, 0x08, None);
        let object = d.0.objects.remove(&(d.0.records.len() - 8)).unwrap();
        let inner = d.0.records.split_off(alone);
        let units = record(1, 0xF009, &numbers(&[0, 0, 100, 100]));
        let first = record(0x0F, 0xF004, &[units, shape(0, 0x201, &[cells([0, 0, 0, 0, 2, 0, 10, 0])])].concat());
        d.0.records.extend(record(0x0F, 0xF003, &[first, inner].concat()));
        d.0.objects.insert(d.0.records.len() - 8, object);

        let (sheet, _) = d.read();
        let [one, two] = &sheet.images[..] else { panic!("{:?}", sheet.images) };
        assert_eq!((one.data.as_slice(), one.anchor.cell, one.source.0.is_none()), (&b"second"[..], CellRef::new(2, 1), true));
        assert_eq!((one.anchor.dx, one.anchor.width, one.anchor.height), (32.0, 96.0, 50.0));
        assert_eq!((two.data.as_slice(), two.anchor.cell), (&b"first"[..], CellRef::new(5, 1)));
        assert_eq!((two.anchor.width, two.anchor.height), (64.0, 100.0));
        let frame = crate::picture_frame(two).unwrap();
        assert_eq!((frame.shown, frame.rotation), ([0.0, 0.25, 1.0, 1.0], 90.0));
        assert!(one.id < two.id);
    }
}
