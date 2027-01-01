//! The charts of an `.xls` workbook, each a run of records of its own ([MS-XLS] 2.1.7.20.1): on a
//! sheet, after the object that holds it, or a sheet by itself. The records make a tree, with
//! `Begin` and `End` around what completes the one before. Each chart is written as the part an
//! `.xlsx` would have and read from it, as those of other formats are, so what the model has no
//! place for is shown and saved too.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use gridcraft_core::{DateSystem, col_to_letters};
use gridcraft_model::{
    Anchor, Chart, Font, Orientation, Preserved, PreservedChart, PreservedPart, PreservedRel, PreservedSheet, Sheet, Stacked, Visibility, Workbook,
};

use crate::chart::{ChartReadBudget, categories, literal, num_data, str_data};
use crate::tables::EMU_PER_PX;
use crate::xls_shapes::{self, Drawing, Look, pattern};
use crate::xml::{esc, esc_attr, num};
use crate::{LeftOut, ReadReport};

const MAX_DEPTH: usize = 24;
/// Records of one chart.
const MAX_NODES: usize = 400_000;
const MAX_SERIES: usize = 2000;
/// Points of a series given a format of their own.
const MAX_POINTS: usize = 4096;

const SERIES: u16 = 0x1003;
const DATA_FORMAT: u16 = 0x1006;
const LINE: u16 = 0x1007;
const MARKER: u16 = 0x1009;
const AREA: u16 = 0x100A;
const PIE: u16 = 0x100B;
const ATTACHED: u16 = 0x100C;
const TEXT_OF_SERIES: u16 = 0x100D;
const GROUP: u16 = 0x1014;
const LEGEND: u16 = 0x1015;
const AXIS: u16 = 0x101D;
const TICK: u16 = 0x101E;
const VALUE_RANGE: u16 = 0x101F;
const AXIS_LINE: u16 = 0x1021;
const TEXT: u16 = 0x1025;
const FONT: u16 = 0x1026;
const LINK: u16 = 0x1027;
const FRAME: u16 = 0x1032;
const AXES: u16 = 0x1041;
const SOURCE: u16 = 0x1051;
const GRADIENT: u16 = 0x1066;

/// A record and the ones that complete it.
#[derive(Debug, Default)]
pub(crate) struct Node {
    id: u16,
    data: Vec<u8>,
    kids: Vec<Node>,
}

/// Puts the records of a chart, as they come, in their tree.
#[derive(Debug, Default)]
pub(crate) struct Tree {
    /// The chart, and the records open in it.
    open: Vec<Node>,
    count: usize,
    /// What is drawn over the chart.
    pub drawing: Drawing,
}

impl Tree {
    pub fn new() -> Tree {
        Tree { open: vec![Node::default()], ..Tree::default() }
    }

    pub fn add(&mut self, id: u16, data: Vec<u8>) {
        match id {
            // What follows completes the last record.
            0x1033 => {
                if let Some(last) = self.open.last_mut().and_then(|n| n.kids.pop()) {
                    self.open.push(last);
                }
            }
            0x1034 => self.close(),
            // Too deep, or too many: the rest is left out.
            _ if self.count > MAX_NODES || self.open.len() > MAX_DEPTH => {}
            _ => {
                self.count += 1;
                if let Some(top) = self.open.last_mut() {
                    top.kids.push(Node { id, data, kids: vec![] });
                }
            }
        }
    }

    fn close(&mut self) {
        if self.open.len() > 1
            && let Some(done) = self.open.pop()
            && let Some(top) = self.open.last_mut()
        {
            top.kids.push(done);
        }
    }

    pub fn done(&mut self) -> Node {
        while self.open.len() > 1 {
            self.close();
        }
        self.open.pop().unwrap_or_default()
    }
}

impl Node {
    fn u16(&self, at: usize) -> Option<u16> {
        Some(u16::from_le_bytes([*self.data.get(at)?, *self.data.get(at + 1)?]))
    }

    fn i16(&self, at: usize) -> Option<i16> {
        self.u16(at).map(|v| v as i16)
    }

    fn u32(&self, at: usize) -> Option<u32> {
        Some(u32::from(self.u16(at)?) | u32::from(self.u16(at + 2)?) << 16)
    }

    fn f64(&self, at: usize) -> Option<f64> {
        let b: [u8; 8] = self.data.get(at..at + 8)?.try_into().ok()?;
        Some(f64::from_le_bytes(b)).filter(|v| v.is_finite())
    }

    fn bit(&self, at: usize, bit: u16) -> bool {
        self.u16(at).is_some_and(|v| v & bit != 0)
    }

    fn all(&self, id: u16) -> impl Iterator<Item = &Node> {
        self.kids.iter().filter(move |n| n.id == id)
    }

    fn kid(&self, id: u16) -> Option<&Node> {
        self.all(id).next()
    }

    /// A text: its length in characters, how wide they are and the characters.
    fn text(&self, at: usize, long: bool) -> Option<String> {
        let (n, at) = if long { (usize::from(self.u16(at)?), at + 2) } else { (usize::from(*self.data.get(at)?), at + 1) };
        let wide = self.data.get(at)? & 1 != 0;
        let b = self.data.get(at + 1..)?;
        let text = if wide {
            String::from_utf16_lossy(&b.chunks_exact(2).take(n).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        } else {
            b.iter().take(n).map(|c| char::from(*c)).collect()
        };
        Some(text.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| !c.is_control() || *c == '\n').collect())
    }
}

/// What the references of the charts say by number.
#[derive(Debug, Default)]
pub(crate) struct Refs {
    /// Each sheet the file has, and its name.
    pub sheets: Vec<String>,
    /// Whether each of the books referred to is this one.
    pub own: Vec<bool>,
    /// Book, first and last sheet.
    pub links: Vec<(u16, u16, u16)>,
    pub names: Vec<String>,
}

impl Refs {
    fn sheet(&self, link: u16) -> Option<&str> {
        let (book, first, last) = *self.links.get(usize::from(link))?;
        (first == last && *self.own.get(usize::from(book))?).then(|| self.sheets.get(usize::from(first)).map(String::as_str)).flatten()
    }

    /// The cells, or the name, that the tokens of an object of `sheet` refer to, which may be cells
    /// of its own sheet.
    pub fn of_object(&self, tokens: &[u8], sheet: &str) -> Option<String> {
        let word = |at: usize| Some(u16::from_le_bytes([*tokens.get(at)?, *tokens.get(at + 1)?]));
        let (first, last) = match (tokens.first()? & 0x1F | 0x20, tokens.len()) {
            (0x24, 5) => (cell(word(1)?, word(3)?), None),
            (0x25, 9) => (cell(word(1)?, word(5)?), Some(cell(word(3)?, word(7)?))),
            _ => return self.formula(tokens),
        };
        let end = last.filter(|last| *last != first).map(|last| format!(":{last}")).unwrap_or_default();
        Some(format!("{}!{first}{end}", gridcraft_formula::quote_sheet(sheet)))
    }

    /// The cells, or the name, that the tokens of a formula refer to. `None` for anything else, as
    /// the cells of another workbook.
    fn formula(&self, tokens: &[u8]) -> Option<String> {
        let mut stack: Vec<Vec<String>> = vec![];
        let mut at = 0;
        let word = |at: usize| Some(u16::from_le_bytes([*tokens.get(at)?, *tokens.get(at + 1)?]));
        while let Some(token) = tokens.get(at) {
            at += 1;
            // The class of an operand doesn't matter here.
            match if *token >= 0x40 { token & 0x1F | 0x20 } else { *token } {
                0x3A => {
                    let (sheet, row, col) = (self.sheet(word(at)?)?, word(at + 2)?, word(at + 4)?);
                    stack.push(vec![format!("{}!{}", gridcraft_formula::quote_sheet(sheet), cell(row, col))]);
                    at += 6;
                }
                0x3B => {
                    let sheet = self.sheet(word(at)?)?;
                    let (first, last) = (cell(word(at + 2)?, word(at + 6)?), cell(word(at + 4)?, word(at + 8)?));
                    let range = if first == last { first } else { format!("{first}:{last}") };
                    stack.push(vec![format!("{}!{range}", gridcraft_formula::quote_sheet(sheet))]);
                    at += 10;
                }
                0x23 => {
                    stack.push(vec![self.names.get(usize::from(word(at)?).checked_sub(1)?)?.clone()]);
                    at += 4;
                }
                0x39 => {
                    let (book, ..) = *self.links.get(usize::from(word(at)?))?;
                    if !*self.own.get(usize::from(book))? {
                        return None;
                    }
                    stack.push(vec![self.names.get(usize::from(word(at + 2)?).checked_sub(1)?)?.clone()]);
                    at += 6;
                }
                0x10 => {
                    let last = stack.pop()?;
                    stack.last_mut()?.extend(last);
                }
                0x15 => {}
                0x26 => at += 6,
                0x29 => at += 2,
                _ => return None,
            }
        }
        let all = stack.pop().filter(|_| stack.is_empty())?;
        match all.as_slice() {
            [one] => Some(one.clone()),
            all => Some(format!("({})", all.join(","))),
        }
    }
}

fn cell(row: u16, col: u16) -> String {
    format!("${}${}", col_to_letters(u32::from(col & 0xFF)), u32::from(row) + 1)
}

/// What the workbook has for its charts.
pub(crate) struct Book<'a> {
    pub refs: &'a Refs,
    pub look: Look<'a>,
    pub formats: &'a HashMap<u16, String>,
}

/// Where the data of a series come from.
enum Source {
    Cells(String),
    /// The copy the chart keeps.
    Values(Vec<Option<String>>),
}

/// How a group of series is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bar,
    Line,
    Pie,
    Ring,
    Area,
    Scatter,
    Bubble,
    Radar,
    FilledRadar,
    Surface,
    Stock,
    PieOfPie,
}

impl Kind {
    fn lines(self) -> bool {
        matches!(self, Kind::Line | Kind::Scatter | Kind::Radar | Kind::Stock)
    }

    fn round(self) -> bool {
        matches!(self, Kind::Pie | Kind::Ring | Kind::PieOfPie)
    }
}

/// A group: its record, the one that says what kind it is, and its series.
struct Group<'a> {
    node: &'a Node,
    of: &'a Node,
    kind: Kind,
    /// In three dimensions, as its record says.
    deep: Option<&'a Node>,
    series: Vec<usize>,
    secondary: bool,
}

struct Series<'a> {
    node: &'a Node,
    /// The trendlines and error bars, which the file has as series of their own.
    extra: Vec<(usize, &'a Node)>,
}

/// The chart those records are, with the part it was read from. `None` when it plots nothing.
pub(crate) fn read(root: &Node, book: &Book<'_>, wb: &Workbook, si: usize, budget: &mut ChartReadBudget) -> Option<(Chart, String)> {
    let chart = root.kid(0x1002)?;
    let mut w = Writer { book, wb, si, chart, cache: HashMap::new(), texts: chart.all(TEXT).collect() };
    w.cache(root);
    let xml = w.chart()?;
    let read = crate::xml::parse(xml.as_bytes()).ok()?;
    let (chart, _) = crate::chart::read_chart_with_budget(&read, budget)?;
    Some((chart, xml))
}

/// Where a chart goes.
pub(crate) enum At {
    /// On a sheet, by its index, with an id of its own.
    Sheet(usize, (u32, Anchor)),
    /// A sheet by itself, after so many of the others. `sheet` has how its page is set up.
    Page { sheet: Box<Sheet>, before: usize, state: u8 },
}

const LINKS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const END: &str = "</c:chartSpace>";
/// The size of a sheet that is only a chart, in EMU.
const PAGE: (f64, f64) = (9_308_969.0, 6_078_325.0);

fn link(id: &str, kind: &str, target: &str) -> PreservedRel {
    PreservedRel { id: id.into(), rel_type: format!("{LINKS}/{kind}"), target: target.into(), external: false }
}

/// Puts the charts in the workbook, each with the part it was read from.
pub(crate) fn place(charts: Vec<(At, Option<Tree>)>, book: &Book<'_>, wb: &mut Workbook, report: &mut ReadReport) {
    let mut budget = ChartReadBudget::new();
    let mut pages = Preserved::default();
    for (n, (at, tree)) in (1u32..).zip(charts) {
        let si = if let At::Sheet(si, _) = &at { *si } else { 0 };
        let mut tree = tree;
        let made = tree.as_mut().map(Tree::done).and_then(|root| read(&root, book, wb, si, &mut budget));
        let Some((mut chart, xml)) = made else {
            if let At::Sheet(si, (id, _)) = at
                && let Some(sheet) = wb.sheet_mut(si)
            {
                sheet.stacking.retain(|s| *s != Stacked::Object(id));
            }
            report.leave(LeftOut::Charts, 1);
            continue;
        };
        let size = match &at {
            At::Sheet(_, (_, anchor)) => (f64::from(anchor.width), f64::from(anchor.height)),
            At::Page { .. } => (PAGE.0 / EMU_PER_PX, PAGE.1 / EMU_PER_PX),
        };
        let drawing = tree.map(|t| t.drawing).unwrap_or_default();
        let over = xls_shapes::over_chart(&drawing, &book.look, size);
        report.leave(LeftOut::Shapes, drawing.objects.len() as u32 - over.as_ref().map_or(0, |o| o.1).min(drawing.objects.len() as u32));
        let mut rels = vec![];
        let mut xml = xml;
        let over = over.map(|(data, _)| {
            let name = format!("xl/drawings/chartShapes{n}.xml");
            rels.push(link("rId1", "chartUserShapes", &name));
            xml.truncate(xml.len() - END.len());
            xml.push_str(&format!("<c:userShapes xmlns:r=\"{LINKS}\" r:id=\"rId1\"/>{END}"));
            PreservedPart {
                name,
                content_type: "application/vnd.openxmlformats-officedocument.drawingml.chartshapes+xml".into(),
                data: data.into_bytes().into(),
                ..PreservedPart::default()
            }
        });
        let part = PreservedPart {
            rels,
            name: format!("xl/charts/chart{n}.xml"),
            content_type: crate::write::CT_CHART.into(),
            data: xml.into_bytes().into(),
            ..PreservedPart::default()
        };
        match at {
            At::Sheet(si, (id, anchor)) => {
                let kept = PreservedChart {
                    id,
                    chart: crate::passthrough::unplaced(&chart),
                    part: part.name.clone(),
                    parts: [part].into_iter().chain(over).collect(),
                };
                (chart.id, chart.anchor) = (id, anchor);
                if let Some(sheet) = wb.sheet_mut(si) {
                    sheet.charts.push(chart);
                    let mut p = sheet.preserved.take().map(Arc::unwrap_or_clone).unwrap_or_default();
                    p.charts.push(kept);
                    sheet.preserved = Some(Arc::new(p));
                }
            }
            At::Page { sheet, before, state } => {
                page(&mut pages, n, part, &sheet, before, state);
                pages.parts.extend(over);
            }
        }
    }
    if !pages.sheets.is_empty() {
        let mut p = wb.preserved.take().map(Arc::unwrap_or_clone).unwrap_or_default();
        p.rels.extend(pages.rels);
        p.parts.extend(pages.parts);
        p.sheets.extend(pages.sheets);
        wb.preserved = Some(Arc::new(p));
    }
}

/// The parts of a sheet that is only a chart, as an `.xlsx` has them.
fn page(p: &mut Preserved, n: u32, chart: PreservedPart, sheet: &Sheet, before: usize, state: u8) {
    const TYPES: &str = "application/vnd.openxmlformats-officedocument";
    let (own, drawing) = (format!("xl/chartsheets/sheet{n}.xml"), format!("xl/drawings/drawing{n}.xml"));
    let print = &sheet.print;
    let [l, r, t, b, header, footer] = print.margins;
    let paper = crate::tables::paper_id(&print.paper).unwrap_or(1);
    let way = if print.orientation == Orientation::Portrait { "portrait" } else { "landscape" };
    let text = |tag: &str, text: &str| if text.is_empty() { String::new() } else { format!("<{tag}>{}</{tag}>", esc(text)) };
    let words = format!("{}{}", text("oddHeader", &print.header), text("oddFooter", &print.footer));
    let words = if words.is_empty() { words } else { format!("<headerFooter>{words}</headerFooter>") };
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<chartsheet xmlns=\"{main}\" xmlns:r=\"{LINKS}\"><sheetPr/><sheetViews><sheetView workbookViewId=\"0\" zoomToFit=\"1\"/></sheetViews><pageMargins left=\"{l}\" right=\"{r}\" top=\"{t}\" bottom=\"{b}\" header=\"{header}\" footer=\"{footer}\"/><pageSetup paperSize=\"{paper}\" orientation=\"{way}\"/>{words}<drawing r:id=\"rId1\"/></chartsheet>"
    );
    let drawn = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<xdr:wsDr xmlns:xdr=\"http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><xdr:absoluteAnchor><xdr:pos x=\"0\" y=\"0\"/><xdr:ext cx=\"{}\" cy=\"{}\"/><xdr:graphicFrame macro=\"\"><xdr:nvGraphicFramePr><xdr:cNvPr id=\"2\" name=\"Chart 1\"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/></xdr:xfrm><a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"><c:chart xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:r=\"{LINKS}\" r:id=\"rId1\"/></a:graphicData></a:graphic></xdr:graphicFrame><xdr:clientData/></xdr:absoluteAnchor></xdr:wsDr>",
        PAGE.0, PAGE.1
    );
    let rel_id = format!("rIdChart{n}");
    p.rels.push(link(&rel_id, "chartsheet", &own));
    p.sheets.push(PreservedSheet {
        name: sheet.name.clone(),
        visibility: match state {
            1 => Visibility::Hidden,
            2 => Visibility::VeryHidden,
            _ => Visibility::Visible,
        },
        rel_id,
        before,
        sheet_id: 10_000 + n,
    });
    let part = |name: String, kind: String, data: String, rels| PreservedPart {
        name,
        content_type: kind,
        data: data.into_bytes().into(),
        rels,
        ..PreservedPart::default()
    };
    p.parts.push(part(own, format!("{TYPES}.spreadsheetml.chartsheet+xml"), xml, vec![link("rId1", "drawing", &drawing)]));
    p.parts.push(part(drawing, crate::write::CT_DRAWING.into(), drawn, vec![link("rId1", "chart", &chart.name)]));
    p.parts.push(chart);
}

struct Writer<'a> {
    book: &'a Book<'a>,
    wb: &'a Workbook,
    si: usize,
    chart: &'a Node,
    /// The chart's copy of its data: values 1, categories 2 and sizes 3, by series.
    cache: HashMap<(u16, u16), Vec<Option<String>>>,
    texts: Vec<&'a Node>,
}

fn val(name: &str, v: impl std::fmt::Display) -> String {
    format!("<c:{name} val=\"{v}\"/>")
}

fn yes(name: &str, v: bool) -> String {
    val(name, u8::from(v))
}

fn wrap(tag: &str, content: &str) -> String {
    if content.is_empty() { String::new() } else { format!("<c:{tag}>{content}</c:{tag}>") }
}

fn solid(rgb: u32) -> String {
    format!("<a:solidFill><a:srgbClr val=\"{rgb:06X}\"/></a:solidFill>")
}

/// A colour of a record: red in the first byte.
fn rgb(v: u32) -> u32 {
    (v & 0xFF) << 16 | v & 0xFF00 | v >> 16 & 0xFF
}

const NO_LINE: &str = "<a:ln><a:noFill/></a:ln>";

impl<'a> Writer<'a> {
    /// The copy of the data: after a record that says of what, the cells of a table with a column
    /// for each series.
    fn cache(&mut self, root: &Node) {
        let mut of = 0;
        for n in root.kids.iter().chain(&self.chart.kids) {
            let value = match n.id {
                0x1065 => {
                    of = n.u16(0).unwrap_or(0);
                    continue;
                }
                0x0203 => n.f64(6).map(num),
                0x0204 => n.text(6, true),
                0x0201 | 0x0205 => None,
                _ => continue,
            };
            let (Some(row), Some(col)) = (n.u16(0), n.u16(2)) else { continue };
            let list = self.cache.entry((of, col)).or_default();
            let row = usize::from(row);
            // Rows come in order; one far away is no reason to make them all.
            if row < list.len() + 40_000 && row >= list.len() {
                list.resize(row + 1, None);
            }
            if let Some(slot) = list.get_mut(row) {
                *slot = value;
            }
        }
    }

    /// The automatic colour of the lines, or the fills, of a series.
    fn auto(&self, i: usize, line: bool) -> u32 {
        // Those of the palette in the order Excel takes them.
        let at = if line { 32 + i % 56 } else { 24 + i % 56 };
        let at = if at > 63 { at - 56 } else { at };
        self.book.look.palette.get(at).copied().unwrap_or(0)
    }

    /// A line, `<a:ln>`. `auto` is the colour of one that has none of its own.
    fn line(&self, n: &Node, auto: u32) -> String {
        if n.u16(4) == Some(5) {
            return NO_LINE.into();
        }
        let own = n.bit(8, 1);
        let color = if own || n.bit(8, 8) && n.u32(0) == Some(0) { auto } else { rgb(n.u32(0).unwrap_or(0)) };
        let width = match n.i16(6) {
            Some(-1) if !own => 3175,
            Some(1) if !own => 25_400,
            Some(2) if !own => 38_100,
            _ => 12_700,
        };
        let style = if own { 0 } else { n.u16(4).unwrap_or(0) };
        let dash = match style {
            1 => "lgDash",
            2 => "sysDash",
            3 => "lgDashDot",
            4 => "lgDashDotDot",
            _ => "",
        };
        let dash = if dash.is_empty() { String::new() } else { format!("<a:prstDash val=\"{dash}\"/>") };
        // The shades of grey of old versions: the line with holes.
        let paint = match style {
            6..=8 => pattern(["pct75", "pct50", "pct25"].get(usize::from(style) - 6).copied().unwrap_or("pct50"), color, 0xFF_FFFF),
            _ => solid(color),
        };
        format!("<a:ln w=\"{width}\">{paint}{dash}</a:ln>")
    }

    /// The fill that `n` has among its records; `auto` for an automatic one.
    fn fill(&self, n: &Node, auto: u32) -> String {
        if let Some(gradient) = n.kid(GRADIENT)
            && let Some(xml) = xls_shapes::gradient(&gradient.data, &self.book.look)
        {
            return xml;
        }
        let Some(area) = n.kid(AREA) else { return String::new() };
        if area.bit(10, 1) {
            return solid(auto);
        }
        let (front, back) = (rgb(area.u32(0).unwrap_or(0)), rgb(area.u32(4).unwrap_or(0)));
        let preset = match area.u16(8).unwrap_or(1) {
            0 => return "<a:noFill/>".into(),
            2 => "pct50",
            3 => "pct75",
            4 => "pct25",
            5 => "dkHorz",
            6 => "dkVert",
            7 => "dkDnDiag",
            8 => "dkUpDiag",
            9 => "smCheck",
            10 => "trellis",
            11 => "ltHorz",
            12 => "ltVert",
            13 => "ltDnDiag",
            14 => "ltUpDiag",
            15 => "smGrid",
            16 => "openDmnd",
            17 => "pct10",
            18 => "pct5",
            _ => return solid(front),
        };
        pattern(preset, front, back)
    }

    /// Fill and line of a box: the chart's, the plot area's, a legend's.
    fn boxed(&self, n: Option<&Node>) -> String {
        let Some(frame) = n else { return "<a:noFill/><a:ln><a:noFill/></a:ln>".into() };
        let line = frame.kid(LINE).map(|l| self.line(l, 0)).unwrap_or_default();
        format!("{}{line}", self.fill(frame, 0xFF_FFFF))
    }

    fn font(&self, index: u16) -> Option<&'a Font> {
        // The font 4 is never written, so those after it are one before.
        self.book.look.fonts.get(usize::from(if index > 4 { index - 1 } else { index }))
    }

    /// The font a text has: what goes in the tag of its run, and inside.
    fn run(&self, font: Option<&Node>, color: Option<u32>) -> (String, String) {
        let Some(f) = font.and_then(|n| n.u16(0)).and_then(|i| self.font(i)) else {
            return (String::new(), color.map(solid).unwrap_or_default());
        };
        let mut attrs =
            format!(" sz=\"{}\" b=\"{}\" i=\"{}\"", (f.size.clamp(1.0, 400.0) * 100.0).round() as i64, u8::from(f.bold), u8::from(f.italic));
        match f.underline {
            gridcraft_model::Underline::None => {}
            gridcraft_model::Underline::Double | gridcraft_model::Underline::DoubleAccounting => attrs.push_str(" u=\"dbl\""),
            _ => attrs.push_str(" u=\"sng\""),
        }
        if f.strike {
            attrs.push_str(" strike=\"sngStrike\"");
        }
        let mut inside = color.map(solid).unwrap_or_default();
        if !f.name.is_empty() {
            let name = esc_attr(&f.name);
            let _ = write!(inside, "<a:latin typeface=\"{name}\"/><a:cs typeface=\"{name}\"/>");
        }
        (attrs, inside)
    }

    /// The font of some text, `c:txPr`. `turn` is as the records have it.
    fn letters(&self, font: Option<&Node>, color: Option<u32>, turn: Option<u16>) -> String {
        let (attrs, inside) = self.run(font, color);
        if attrs.is_empty() && inside.is_empty() && turn.is_none() {
            return String::new();
        }
        format!(
            "<c:txPr>{}<a:lstStyle/><a:p><a:pPr><a:defRPr{attrs}>{inside}</a:defRPr></a:pPr><a:endParaRPr lang=\"en-US\"/></a:p></c:txPr>",
            turned(turn)
        )
    }

    /// The colour and the turn of a Text record.
    fn text_look(n: &Node) -> (Option<u32>, Option<u16>) {
        (n.u32(4).filter(|_| !n.bit(24, 1)).map(rgb), n.u16(30).filter(|t| *t != 0))
    }

    fn txpr(&self, n: &Node) -> String {
        let (color, turn) = Self::text_look(n);
        self.letters(n.kid(FONT), color, turn)
    }

    /// The words of a text, or the cell that has them.
    fn words(&self, n: &Node) -> String {
        if let Some(Source::Cells(f)) = n.all(SOURCE).find(|s| s.data.first() == Some(&0)).and_then(|s| self.source(s, None)) {
            return str_data("tx", &f, self.wb, self.si);
        }
        let Some(text) = n.kid(TEXT_OF_SERIES).and_then(|t| t.text(2, false)).filter(|t| !t.is_empty()) else { return String::new() };
        let (color, turn) = Self::text_look(n);
        let (attrs, inside) = self.run(n.kid(FONT), color);
        let mut x = format!("<c:tx><c:rich>{}<a:lstStyle/>", turned(turn));
        for line in text.split('\n') {
            let _ = write!(
                x,
                "<a:p><a:pPr><a:defRPr{attrs}>{inside}</a:defRPr></a:pPr><a:r><a:rPr lang=\"en-US\"{attrs}>{inside}</a:rPr><a:t>{}</a:t></a:r></a:p>",
                esc(line)
            );
        }
        x + "</c:rich></c:tx>"
    }

    /// The title of the chart (1) or of an axis: values 2, categories 3 and series 7.
    fn title(&self, among: &[&Node], of: u16) -> String {
        let is = |n: &&&Node| n.kid(LINK).is_some_and(|l| l.u16(0) == Some(of)) && !n.bit(24, 0x40);
        let Some(n) = among.iter().find(is) else { return String::new() };
        let words = self.words(n);
        if words.is_empty() {
            return String::new();
        }
        // The font of words that a cell has.
        let font = if words.contains("<c:strRef>") { self.txpr(n) } else { String::new() };
        format!("<c:title>{words}<c:overlay val=\"0\"/>{}{font}</c:title>", wrap("spPr", &self.boxed(n.kid(FRAME))))
    }

    /// What a series refers to; the copy the chart keeps of cells it can't tell.
    fn source(&self, n: &Node, cached: Option<(u16, usize)>) -> Option<Source> {
        let tokens = usize::from(n.u16(6)?);
        if n.data.get(1) == Some(&2)
            && tokens > 0
            && let Some(f) = self.book.refs.formula(n.data.get(8..8 + tokens)?)
        {
            return Some(Source::Cells(f));
        }
        let (of, i) = cached?;
        self.cache.get(&(of, u16::try_from(i).ok()?)).filter(|v| v.iter().any(Option::is_some)).cloned().map(Source::Values)
    }

    /// The source of the values (1), the categories (2) or the sizes (3) of a series.
    fn of_series(&self, i: usize, s: &Node, what: u8) -> Option<Source> {
        self.source(s.all(SOURCE).find(|n| n.data.first() == Some(&what))?, Some((what.into(), i)))
    }

    fn data(&self, tag: &str, s: Option<&Source>) -> String {
        match s {
            Some(Source::Cells(f)) => num_data(tag, Some(f), None, self.wb, self.si),
            Some(Source::Values(v)) => num_data(tag, Some(&literal(v, true)), None, self.wb, self.si),
            None => num_data(tag, None, None, self.wb, self.si),
        }
    }

    /// The number format with a number, when the text has one of its own.
    fn numbers(&self, format: Option<u16>) -> String {
        let code = format
            .filter(|f| *f != 0)
            .and_then(|f| self.book.formats.get(&f).map(String::as_str).or_else(|| crate::tables::builtin_format(f.into())));
        code.map(|c| format!("<c:numFmt formatCode=\"{}\" sourceLinked=\"0\"/>", esc_attr(c))).unwrap_or_default()
    }

    fn chart(&self) -> Option<String> {
        let all: Vec<&Node> = self.chart.all(SERIES).take(MAX_SERIES).collect();
        let mut series: Vec<Series<'_>> = all.iter().map(|node| Series { node, extra: vec![] }).collect();
        for (i, node) in all.iter().enumerate() {
            if let Some(of) = node.kid(0x104A).and_then(|p| p.u16(0)).and_then(|p| usize::from(p).checked_sub(1))
                && let Some(s) = series.get_mut(of)
            {
                s.extra.push((i, *node));
            }
        }
        let axes: Vec<&Node> = self.chart.all(AXES).collect();
        let mut groups = self.groups(&axes, &all);
        groups.retain(|g| !g.series.is_empty());
        if groups.is_empty() {
            return None;
        }

        let mut x = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
        );
        if self.wb.date_system == DateSystem::D1904 {
            x.push_str("<c:date1904 val=\"1\"/>");
        }
        x.push_str("<c:roundedCorners val=\"0\"/><c:chart>");
        let title = self.title(&self.texts, 1);
        let _ = write!(x, "{title}{}", yes("autoTitleDeleted", title.is_empty()));
        let deep = groups.iter().find_map(|g| g.deep.map(|d| (d, g.kind)));
        if let Some((d, kind)) = deep {
            x.push_str(&view(d, kind));
            for of in ["floor", "sideWall", "backWall"] {
                let wall = self.wall(&axes, of == "floor");
                let _ = write!(x, "<c:{of}>{}{}</c:{of}>", val("thickness", 0), wrap("spPr", &wall));
            }
        }
        let properties = self.chart.kid(0x1044);
        x.push_str("<c:plotArea>");
        if properties.is_some_and(|p| p.bit(0, 0x10))
            && let Some(at) = axes.first().and_then(|a| a.kid(0x104F))
        {
            x.push_str(&layout([at.i16(4), at.i16(8), at.i16(12), at.i16(16)]));
        }
        for g in &groups {
            self.group(&mut x, g, &series);
        }
        for (secondary, node) in axes.iter().enumerate().take(2) {
            let own: Vec<&Group<'_>> = groups.iter().filter(|g| g.secondary == (secondary == 1)).collect();
            if own.first().is_some_and(|g| !g.kind.round()) {
                self.axes(&mut x, node, &own, secondary == 1, &series);
            }
        }
        if let Some(table) = self.chart.kid(0x1063).or_else(|| axes.iter().find_map(|a| a.kid(0x1063))) {
            let _ = write!(
                x,
                "<c:dTable>{}{}{}{}{}</c:dTable>",
                yes("showHorzBorder", table.bit(0, 1)),
                yes("showVertBorder", table.bit(0, 2)),
                yes("showOutline", table.bit(0, 4)),
                yes("showKeys", table.bit(0, 8)),
                table.kid(TEXT).map(|t| self.txpr(t)).unwrap_or_default()
            );
        }
        // The frame after the record of the plot area is its own.
        let plot = axes.first().and_then(|a| {
            let at = a.kids.iter().position(|n| n.id == 0x1035)?;
            a.kids.get(at + 1..)?.iter().find(|n| n.id == FRAME)
        });
        let _ = write!(x, "{}</c:plotArea>", wrap("spPr", &self.boxed(plot)));
        x.push_str(&self.legend(&axes, &all));
        let blanks = match properties.and_then(|p| p.data.get(2)) {
            Some(1) => "zero",
            Some(2) => "span",
            _ => "gap",
        };
        let visible = properties.is_none_or(|p| p.bit(0, 2));
        let _ = write!(x, "{}{}</c:chart>", yes("plotVisOnly", visible), val("dispBlanksAs", blanks));
        x.push_str(&wrap("spPr", &self.boxed(self.chart.kid(FRAME))));
        x.push_str(&self.usual_letters());
        x.push_str(END);
        Some(x)
    }

    /// The font of the texts that have none: the one after the record that says it is that of all.
    fn usual_letters(&self) -> String {
        let kids = &self.chart.kids;
        let of_all = kids.iter().zip(kids.iter().skip(1)).filter(|(d, t)| d.id == 0x1024 && t.id == TEXT && matches!(d.u16(0), Some(2 | 3)));
        of_all.map(|(_, t)| t).last().map(|t| self.letters(t.kid(FONT), None, None)).unwrap_or_default()
    }

    fn groups(&self, axes: &[&'a Node], all: &[&'a Node]) -> Vec<Group<'a>> {
        let mut out = vec![];
        for (secondary, a) in axes.iter().enumerate().take(2) {
            for node in a.all(GROUP) {
                let kind = node.kids.iter().find_map(|n| {
                    Some((
                        n,
                        match n.id {
                            0x1017 => Kind::Bar,
                            0x1018 => Kind::Line,
                            0x1019 if n.u16(2).unwrap_or(0) > 0 => Kind::Ring,
                            0x1019 => Kind::Pie,
                            0x101A => Kind::Area,
                            0x101B if n.bit(4, 1) => Kind::Bubble,
                            0x101B => Kind::Scatter,
                            0x103E => Kind::Radar,
                            0x103F => Kind::Surface,
                            0x1040 => Kind::FilledRadar,
                            0x1061 => Kind::PieOfPie,
                            _ => return None,
                        },
                    ))
                });
                let Some((of, kind)) = kind else { continue };
                let number = node.u16(18).unwrap_or(0);
                let mine = |n: &&Node| n.kid(0x104A).is_none() && n.kid(0x1045).and_then(|c| c.u16(0)) == Some(number);
                let series: Vec<usize> = all.iter().enumerate().filter(|(_, n)| mine(n)).map(|(i, _)| i).collect();
                // Lines joined from the highest to the lowest are prices.
                let joined = node.all(0x101C).any(|n| n.u16(0) == Some(1));
                let kind = if kind == Kind::Line && joined && matches!(series.len(), 3 | 4) { Kind::Stock } else { kind };
                out.push(Group { node, of, kind, deep: node.kid(0x103A), series, secondary: secondary == 1 });
            }
        }
        out
    }

    fn group(&self, x: &mut String, g: &Group<'_>, series: &[Series<'_>]) {
        let sers: String = g.series.iter().filter_map(|i| series.get(*i).map(|s| (*i, s))).map(|(i, s)| self.series(i, s, g)).collect();
        let flags = |at: usize| (g.of.bit(at, 1), g.of.bit(at, 2));
        let grouping = |(stacked, share): (bool, bool)| {
            if share {
                "percentStacked"
            } else if stacked {
                "stacked"
            } else {
                "standard"
            }
        };
        let vary = yes("varyColors", g.kind.round() || g.series.len() == 1 && g.node.bit(16, 1));
        let ids = if g.secondary { "<c:axId val=\"3\"/><c:axId val=\"4\"/>" } else { "<c:axId val=\"1\"/><c:axId val=\"2\"/>" };
        let along = g.deep.is_some_and(|d| self.along(g, d));
        let ids = if along { format!("{ids}<c:axId val=\"5\"/>") } else { ids.to_string() };
        let three = if g.deep.is_some() { "3D" } else { "" };
        // Lines from the points down to the axis.
        let drops = |n: u16, tag: &str| {
            let after = g.node.kids.iter().skip_while(|k| !(k.id == 0x101C && k.u16(0) == Some(n))).nth(1).filter(|k| k.id == LINE);
            after.map(|l| format!("<c:{tag}>{}</c:{tag}>", wrap("spPr", &self.line(l, 0)))).unwrap_or_default()
        };
        let bars = || {
            let all: Vec<&Node> = g.node.all(0x103D).take(2).collect();
            let [up, down] = all.as_slice() else { return String::new() };
            let one = |tag: &str, n: &Node, auto: u32| {
                let line = n.kid(LINE).map(|l| self.line(l, 0)).unwrap_or_default();
                format!("<c:{tag}>{}</c:{tag}>", wrap("spPr", &format!("{}{line}", self.fill(n, auto))))
            };
            format!(
                "<c:upDownBars>{}{}{}</c:upDownBars>",
                val("gapWidth", up.u16(0).unwrap_or(150).min(500)),
                one("upBars", up, 0xFF_FFFF),
                one("downBars", down, 0)
            )
        };
        let _ = match g.kind {
            Kind::Bar => {
                let stacked = grouping((g.of.bit(4, 2), g.of.bit(4, 4)));
                let stacked = if stacked != "standard" {
                    stacked
                } else if along {
                    "standard"
                } else {
                    "clustered"
                };
                let gap = val("gapWidth", g.of.u16(2).unwrap_or(150).min(500));
                let end = if g.deep.is_some() { val("shape", "box") } else { val("overlap", -i32::from(g.of.i16(0).unwrap_or(0)).clamp(-100, 100)) };
                let across = val("barDir", if g.of.bit(4, 1) { "bar" } else { "col" });
                write!(x, "<c:bar{three}Chart>{across}{}{vary}{sers}{gap}{end}{ids}</c:bar{three}Chart>", val("grouping", stacked))
            }
            Kind::Line => {
                let end = if g.deep.is_some() { String::new() } else { format!("{}{}<c:marker val=\"1\"/>", drops(1, "hiLowLines"), bars()) };
                let grouping = val("grouping", grouping(flags(0)));
                write!(x, "<c:line{three}Chart>{grouping}{vary}{sers}{}{end}{ids}</c:line{three}Chart>", drops(0, "dropLines"))
            }
            Kind::Area => {
                let grouping = val("grouping", grouping(flags(0)));
                write!(x, "<c:area{three}Chart>{grouping}{vary}{sers}{}{ids}</c:area{three}Chart>", drops(0, "dropLines"))
            }
            Kind::Pie if g.deep.is_some() => write!(x, "<c:pie3DChart>{vary}{sers}</c:pie3DChart>"),
            Kind::Pie => write!(x, "<c:pieChart>{vary}{sers}{}</c:pieChart>", val("firstSliceAng", g.of.u16(0).unwrap_or(0).min(360))),
            Kind::Ring => write!(
                x,
                "<c:doughnutChart>{vary}{sers}{}{}</c:doughnutChart>",
                val("firstSliceAng", g.of.u16(0).unwrap_or(0).min(360)),
                val("holeSize", g.of.u16(2).unwrap_or(50).clamp(10, 90))
            ),
            Kind::PieOfPie => {
                let bar = g.of.data.first() == Some(&2);
                write!(
                    x,
                    "<c:ofPieChart>{}{vary}{sers}{}{}<c:serLines/></c:ofPieChart>",
                    val("ofPieType", if bar { "bar" } else { "pie" }),
                    val("gapWidth", g.of.u16(10).unwrap_or(100).min(500)),
                    val("secondPieSize", g.of.u16(8).unwrap_or(75).clamp(5, 200))
                )
            }
            Kind::Scatter => write!(x, "<c:scatterChart><c:scatterStyle val=\"lineMarker\"/>{vary}{sers}{ids}</c:scatterChart>"),
            Kind::Bubble => write!(
                x,
                "<c:bubbleChart>{vary}{sers}{}{}{ids}</c:bubbleChart>",
                val("bubbleScale", g.of.u16(0).unwrap_or(100).min(300)),
                yes("showNegBubbles", g.of.bit(4, 2))
            ),
            Kind::Radar | Kind::FilledRadar => {
                let style = val("radarStyle", if g.kind == Kind::Radar { "marker" } else { "filled" });
                write!(x, "<c:radarChart>{style}{vary}{sers}{ids}</c:radarChart>")
            }
            Kind::Surface => {
                let bare = yes("wireframe", !g.of.bit(0, 1));
                write!(x, "<c:surface{three}Chart>{bare}{sers}{ids}</c:surface{three}Chart>")
            }
            Kind::Stock => write!(x, "<c:stockChart>{sers}{}{}{}{ids}</c:stockChart>", drops(0, "dropLines"), drops(1, "hiLowLines"), bars()),
        };
    }

    /// Whether the series stand one behind another, on an axis of their own.
    fn along(&self, g: &Group<'_>, deep: &Node) -> bool {
        let stacked = match g.kind {
            Kind::Bar => g.of.bit(4, 6) || deep.bit(12, 2),
            Kind::Line | Kind::Surface => false,
            Kind::Area => g.of.bit(0, 3),
            _ => true,
        };
        !stacked && !g.secondary
    }

    /// Looks for a record among the formats of a series, or a point, and then of its group.
    fn format<'n>(own: Option<&'n Node>, group: &'n Node, id: u16) -> Option<&'n Node> {
        own.and_then(|f| f.kid(id)).or_else(|| group.kid(DATA_FORMAT).and_then(|f| f.kid(id)))
    }

    /// Fill and line of a series, or of one of its points.
    fn look(&self, own: Option<&Node>, g: &Group<'_>, color: usize) -> String {
        let of_group = g.node.kid(DATA_FORMAT);
        let line = Self::format(own, g.node, LINE);
        if g.kind.lines() && g.deep.is_none() {
            let auto = self.auto(color, true);
            return line.map_or_else(|| format!("<a:ln w=\"12700\">{}</a:ln>", solid(auto)), |l| self.line(l, auto));
        }
        let auto = self.auto(color, false);
        let has = |n: &&Node| n.kid(AREA).is_some() || n.kid(GRADIENT).is_some();
        let fill = own.filter(has).or(of_group.filter(has)).map_or_else(|| solid(auto), |n| self.fill(n, auto));
        let line = line.map_or_else(|| format!("<a:ln w=\"12700\">{}</a:ln>", solid(0)), |l| self.line(l, 0));
        format!("{fill}{line}")
    }

    fn marker(&self, own: Option<&Node>, g: &Group<'_>, color: usize) -> String {
        const USUAL: [&str; 9] = ["diamond", "square", "triangle", "x", "star", "circle", "plus", "dot", "dash"];
        let auto = self.auto(color, true);
        let usual = USUAL.get(color % USUAL.len()).copied().unwrap_or("square");
        let Some(m) = Self::format(own, g.node, MARKER) else {
            return format!("<c:marker>{}{}<c:spPr>{}</c:spPr></c:marker>", val("symbol", usual), val("size", 5), solid(auto));
        };
        let own = m.bit(10, 1);
        let symbol = match m.u16(8) {
            Some(0) => return "<c:marker><c:symbol val=\"none\"/></c:marker>".into(),
            _ if own => usual,
            Some(2) => "diamond",
            Some(3) => "triangle",
            Some(4) => "x",
            Some(5) => "star",
            Some(6) => "dot",
            Some(7) => "dash",
            Some(8) => "circle",
            Some(9) => "plus",
            _ => "square",
        };
        let size = m.u32(16).map_or(5, |s| ((s + 10) / 20).clamp(2, 72));
        let (line, fill) = if own { (auto, auto) } else { (rgb(m.u32(0).unwrap_or(0)), rgb(m.u32(4).unwrap_or(0))) };
        let fill = if m.bit(10, 0x10) { "<a:noFill/>".into() } else { solid(fill) };
        let line = if m.bit(10, 0x20) { NO_LINE.into() } else { format!("<a:ln w=\"9525\">{}</a:ln>", solid(line)) };
        format!("<c:marker>{}{}<c:spPr>{fill}{line}</c:spPr></c:marker>", val("symbol", symbol), val("size", size))
    }

    fn series(&self, i: usize, s: &Series<'_>, g: &Group<'_>) -> String {
        let mut x = format!("<c:ser><c:idx val=\"{i}\"/><c:order val=\"{i}\"/>");
        let formats: Vec<&Node> = s.node.all(DATA_FORMAT).collect();
        let own = formats.iter().copied().find(|f| f.u16(0) == Some(0xFFFF));
        let color = own.and_then(|f| f.u16(4)).map_or(i, usize::from);
        match s.node.all(SOURCE).find(|n| n.data.first() == Some(&0)).and_then(|n| self.source(n, None)) {
            Some(Source::Cells(f)) => x.push_str(&str_data("tx", &f, self.wb, self.si)),
            _ => {
                if let Some(name) = s.node.kid(TEXT_OF_SERIES).and_then(|t| t.text(2, false)).filter(|t| !t.is_empty()) {
                    let _ = write!(x, "<c:tx><c:v>{}</c:v></c:tx>", esc(&name));
                }
            }
        }
        let lines = g.kind.lines() && g.deep.is_none();
        if !g.kind.round() {
            x.push_str(&wrap("spPr", &self.look(own, g, color)));
        }
        if lines {
            x.push_str(&self.marker(own, g, color));
        }
        if matches!(g.kind, Kind::Bar | Kind::Bubble) {
            let invert = Self::format(own, g.node, AREA).is_some_and(|a| a.bit(10, 2));
            x.push_str(&yes("invertIfNegative", invert));
        }
        let out = |f: Option<&Node>| Self::format(f, g.node, PIE).and_then(|p| p.u16(0)).filter(|e| *e > 0 && g.kind.round()).map(|e| e.min(400));
        if let Some(out) = out(own) {
            x.push_str(&val("explosion", out));
        }
        let values = self.of_series(i, s.node, 1);
        let vary = g.kind.round() || g.series.len() == 1 && g.node.bit(16, 1) && !matches!(g.kind, Kind::Area | Kind::Surface | Kind::FilledRadar);
        self.points(&mut x, &formats, own, g, color, if vary { self.count(s.node, values.as_ref()) } else { 0 }, &out);
        if !matches!(g.kind, Kind::Surface) {
            x.push_str(&self.labels(i, own, &formats, g));
        }
        if matches!(g.kind, Kind::Bar | Kind::Line | Kind::Area | Kind::Scatter | Kind::Bubble) && g.deep.is_none() {
            for (_, n) in &s.extra {
                x.push_str(&self.trendline(n));
            }
            x.push_str(&self.error_bars(s, g.kind));
        }
        let along = self.of_series(i, s.node, 2);
        match g.kind {
            Kind::Scatter | Kind::Bubble => {
                if let Some(at) = &along {
                    x.push_str(&self.data("xVal", Some(at)));
                }
                x.push_str(&self.data("yVal", values.as_ref()));
            }
            _ => {
                match (&along, &values) {
                    (Some(Source::Cells(f)), v) => {
                        let v = if let Some(Source::Cells(v)) = v { v.as_str() } else { "" };
                        x.push_str(&categories(f, v, self.wb, self.si));
                    }
                    (Some(Source::Values(v)), _) => x.push_str(&str_data("cat", &literal(v, false), self.wb, self.si)),
                    (None, _) => {}
                }
                x.push_str(&self.data("val", values.as_ref()));
            }
        }
        let smooth =
            Self::format(own, g.node, 0x105D).is_some_and(|f| f.bit(0, 1)) || Self::format(own, g.node, ATTACHED).is_some_and(|f| f.bit(0, 8));
        match g.kind {
            Kind::Bubble => {
                x.push_str(&self.data("bubbleSize", self.of_series(i, s.node, 3).as_ref()));
                x.push_str(&yes("bubble3D", Self::format(own, g.node, 0x105D).is_some_and(|f| f.bit(0, 2))));
            }
            Kind::Bar if g.deep.is_some() => {
                let shape = Self::format(own, g.node, 0x105F).map(|n| (n.data.first().copied().unwrap_or(0), n.data.get(1).copied().unwrap_or(0)));
                x.push_str(&val(
                    "shape",
                    match shape {
                        Some((1, 0)) => "cylinder",
                        Some((1, 1)) => "cone",
                        Some((1, 2)) => "coneToMax",
                        Some((_, 1)) => "pyramid",
                        Some((_, 2)) => "pyramidToMax",
                        _ => "box",
                    },
                ));
            }
            Kind::Scatter | Kind::Line if g.deep.is_none() => x.push_str(&yes("smooth", smooth)),
            Kind::Stock => x.push_str("<c:smooth val=\"0\"/>"),
            _ => {}
        }
        x.push_str("</c:ser>");
        x
    }

    /// How many points a series has.
    fn count(&self, s: &Node, values: Option<&Source>) -> usize {
        let cells = match values {
            Some(Source::Values(v)) => v.len(),
            Some(Source::Cells(f)) => {
                let areas = self.wb.reference_areas(self.si, f).unwrap_or_default();
                areas.iter().map(|(_, r)| usize::try_from(r.count()).unwrap_or(usize::MAX)).fold(0, usize::saturating_add)
            }
            None => 0,
        };
        cells.max(s.u16(6).unwrap_or(0).into()).min(MAX_POINTS)
    }

    /// The points with a look of their own. `vary` of them have the colours a series would.
    fn points(
        &self,
        x: &mut String,
        formats: &[&Node],
        own: Option<&Node>,
        g: &Group<'_>,
        color: usize,
        vary: usize,
        out: &dyn Fn(Option<&Node>) -> Option<u16>,
    ) {
        let mut points: Vec<(usize, Option<&Node>)> =
            formats.iter().filter_map(|f| Some((usize::from(f.u16(0).filter(|p| *p != 0xFFFF)?), Some(*f)))).take(MAX_POINTS).collect();
        let known: std::collections::HashSet<usize> = points.iter().map(|(p, _)| *p).collect();
        points.extend((0..vary).filter(|p| !known.contains(p)).map(|p| (p, None)));
        points.sort_by_key(|(p, _)| *p);
        points.dedup_by_key(|(p, _)| *p);
        let has = |n: &Node, all: &[u16]| all.iter().any(|id| n.kid(*id).is_some());
        for (p, f) in points {
            // Without a format of its own it has that of the series, or one of the usual colours.
            let color = if vary > 0 { p } else { color };
            let from = if f.is_some_and(|f| has(f, &[LINE, AREA, GRADIENT, MARKER])) { f } else { own };
            if from.is_none() && vary == 0 || f.is_some_and(|f| !has(f, &[LINE, AREA, GRADIENT, MARKER, PIE])) && vary == 0 {
                continue;
            }
            let _ = write!(x, "<c:dPt><c:idx val=\"{p}\"/>");
            if g.kind.lines() && g.deep.is_none() {
                x.push_str(&self.marker(from, g, color));
            } else if g.kind == Kind::Bar {
                x.push_str("<c:invertIfNegative val=\"0\"/>");
            }
            x.push_str("<c:bubble3D val=\"0\"/>");
            if let Some(out) = out(f) {
                x.push_str(&val("explosion", out));
            }
            let _ = write!(x, "{}</c:dPt>", wrap("spPr", &self.look(from, g, color)));
        }
    }

    /// The labels of the points: those of the series, and those one has by itself.
    fn labels(&self, i: usize, own: Option<&Node>, formats: &[&Node], g: &Group<'_>) -> String {
        let of = |n: &&Node| n.kid(LINK).filter(|l| l.u16(0) == Some(4) && l.u16(2).map(usize::from) == Some(i)).and_then(|l| l.u16(4));
        let texts: Vec<(u16, &Node)> = self.texts.iter().filter_map(|n| Some((of(n)?, *n))).take(MAX_POINTS).collect();
        let mut x = String::new();
        let mut one: Vec<(u16, &Node)> = texts.iter().filter(|(p, _)| *p != 0xFFFF).copied().collect();
        one.sort_by_key(|(p, _)| *p);
        one.dedup_by_key(|(p, _)| *p);
        for (p, n) in one {
            let _ = write!(x, "<c:dLbl><c:idx val=\"{p}\"/>");
            let format = formats.iter().copied().find(|f| f.u16(0) == Some(p));
            let words = if n.bit(24, 0x10) { String::new() } else { self.words(n) };
            match self.label(Some(n), format.and_then(|f| f.kid(ATTACHED)), g) {
                _ if n.bit(24, 0x40) => x.push_str("<c:delete val=\"1\"/>"),
                Some(shown) => x.push_str(&format!("{words}{shown}")),
                None if !words.is_empty() => x.push_str(&format!("{words}{}{}", self.txpr(n), show([true, false, false, false, false, false]))),
                None => x.push_str("<c:delete val=\"1\"/>"),
            }
            x.push_str("</c:dLbl>");
        }
        let all = texts.iter().find(|(p, _)| *p == 0xFFFF).map(|(_, n)| *n).filter(|n| !n.bit(24, 0x40));
        match self.label(all, Self::format(own, g.node, ATTACHED), g) {
            Some(shown) => x.push_str(&shown),
            None if x.is_empty() => return x,
            None => x.push_str(&show([false; 6])),
        }
        wrap("dLbls", &x)
    }

    /// What a label shows and how. `None` when nothing.
    fn label(&self, text: Option<&Node>, attached: Option<&Node>, g: &Group<'_>) -> Option<String> {
        let t = |bit: u16| text.is_some_and(|n| n.bit(24, bit));
        let a = |bit: u16| text.is_none() && attached.is_some_and(|n| n.bit(0, bit));
        // Newer versions say it apart, as the name of the series has no place in the others.
        let newer = text.and_then(|n| n.kids.iter().find(|k| k.id == 0x086B));
        let n = |bit: u16| newer.is_some_and(|n| n.bit(12, bit));
        let both = t(0x0800) || a(4);
        let shows = [
            t(2) || a(0x20 << 8),
            t(4) || a(1) || n(4),
            t(0x4000) || a(0x10) || both || n(2),
            n(1),
            t(0x1000) || a(2) || both || n(8),
            t(0x2000) || a(0x20) || n(0x10),
        ];
        if !shows.iter().skip(1).any(|s| *s) {
            return None;
        }
        let place = match (text.and_then(|n| n.u16(28)).map_or(0, |p| p & 0x0F), g.kind) {
            _ if g.deep.is_some() && g.kind != Kind::Pie => "",
            (1, Kind::Bar) if !g.of.bit(4, 6) => "outEnd",
            (1, Kind::Pie | Kind::PieOfPie) => "outEnd",
            (2, Kind::Bar | Kind::Pie | Kind::PieOfPie) => "inEnd",
            (3, Kind::Bar | Kind::Pie | Kind::PieOfPie | Kind::Line | Kind::Scatter | Kind::Bubble | Kind::Stock) => "ctr",
            (4, Kind::Bar) => "inBase",
            (5, Kind::Line | Kind::Scatter | Kind::Bubble | Kind::Stock) => "t",
            (6, Kind::Line | Kind::Scatter | Kind::Bubble | Kind::Stock) => "b",
            (7, Kind::Line | Kind::Scatter | Kind::Bubble | Kind::Stock) => "l",
            (8, Kind::Line | Kind::Scatter | Kind::Bubble | Kind::Stock) => "r",
            (9, Kind::Pie | Kind::PieOfPie) => "bestFit",
            _ => "",
        };
        let mut x = String::new();
        if let Some(text) = text {
            let format = text.all(SOURCE).find(|s| s.data.first() == Some(&0)).filter(|s| s.bit(2, 1)).and_then(|s| s.u16(4));
            let frame = text.kid(FRAME).map(|f| wrap("spPr", &self.boxed(Some(f)))).unwrap_or_default();
            let _ = write!(x, "{}{frame}{}", self.numbers(format), self.txpr(text));
        }
        if !place.is_empty() {
            x.push_str(&val("dLblPos", place));
        }
        x.push_str(&show(shows));
        if let Some(between) = newer.and_then(|n| n.text(14, true)).filter(|s| !s.is_empty()) {
            let _ = write!(x, "<c:separator>{}</c:separator>", esc(&between));
        }
        Some(x)
    }

    fn trendline(&self, n: &Node) -> String {
        let Some(t) = n.kid(0x104B) else { return String::new() };
        let mut x = String::from("<c:trendline>");
        if let Some(name) = n.kid(TEXT_OF_SERIES).and_then(|t| t.text(2, false)).filter(|t| !t.is_empty()) {
            let _ = write!(x, "<c:name>{}</c:name>", esc(&name));
        }
        let own = n.kid(DATA_FORMAT);
        let line = own.and_then(|f| f.kid(LINE)).map_or_else(|| format!("<a:ln w=\"25400\">{}</a:ln>", solid(0)), |l| self.line(l, 0));
        x.push_str(&wrap("spPr", &line));
        let order = t.data.get(1).copied().unwrap_or(2);
        let (kind, extra) = match t.data.first() {
            Some(1) => ("exp", String::new()),
            Some(2) => ("log", String::new()),
            Some(3) => ("power", String::new()),
            Some(4) => ("movingAvg", val("period", order.max(2))),
            _ if order <= 1 => ("linear", String::new()),
            _ => ("poly", val("order", order.min(6))),
        };
        let _ = write!(x, "{}{extra}", val("trendlineType", kind));
        for (tag, at) in [("forward", 12), ("backward", 20)] {
            if let Some(n) = t.f64(at).filter(|n| *n > 0.0) {
                x.push_str(&val(tag, num(n)));
            }
        }
        // What isn't a number says that nothing forces where it crosses.
        if let Some(n) = t.f64(2).filter(|_| matches!(kind, "linear" | "poly" | "exp")) {
            x.push_str(&val("intercept", num(n)));
        }
        let flag = |at: usize| t.data.get(at).is_some_and(|b| *b != 0);
        let _ = write!(x, "{}{}</c:trendline>", yes("dispRSqr", flag(11)), yes("dispEq", flag(10)));
        x
    }

    /// The error bars, which come one side each.
    fn error_bars(&self, s: &Series<'_>, kind: Kind) -> String {
        let mut x = String::new();
        let sides: Vec<(usize, &Node, &Node)> = s.extra.iter().filter_map(|(i, n)| Some((*i, *n, n.kid(0x105B)?))).collect();
        for (along, plus, minus) in [(true, 1u8, 2u8), (false, 3, 4)] {
            let side = |of: u8| sides.iter().find(|(_, _, b)| b.data.first() == Some(&of));
            let (up, down) = (side(plus), side(minus));
            let Some((_, n, bar)) = up.or(down) else { continue };
            // Only charts of points have them along.
            let pair = matches!(kind, Kind::Scatter | Kind::Bubble);
            if along && !pair {
                continue;
            }
            x.push_str("<c:errBars>");
            if pair {
                x.push_str(&val("errDir", if along { "x" } else { "y" }));
            }
            let sides = match (up, down) {
                (Some(_), Some(_)) => "both",
                (Some(_), None) => "plus",
                _ => "minus",
            };
            x.push_str(&val("errBarType", sides));
            let amount = bar.f64(4).unwrap_or(0.0);
            let (of, data) = match bar.data.get(1) {
                Some(1) => ("percentage", val("val", num(amount))),
                Some(3) => ("stdDev", val("val", num(amount))),
                Some(4) => {
                    let one = |tag: &str, side: Option<&(usize, &Node, &Node)>| {
                        side.and_then(|(i, n, _)| self.of_series(*i, n, 1)).map(|v| self.data(tag, Some(&v))).unwrap_or_default()
                    };
                    ("cust", format!("{}{}", one("plus", up), one("minus", down)))
                }
                Some(5) => ("stdErr", String::new()),
                _ => ("fixedVal", val("val", num(amount))),
            };
            let line = n.kid(DATA_FORMAT).and_then(|f| f.kid(LINE)).map(|l| self.line(l, 0)).unwrap_or_default();
            let ends = bar.data.get(2).is_some_and(|e| *e == 0);
            let _ = write!(x, "{}{}{data}{}</c:errBars>", val("errValType", of), yes("noEndCap", ends), wrap("spPr", &line));
        }
        x
    }

    /// The walls of a chart in three dimensions, or its floor.
    fn wall(&self, axes: &[&Node], floor: bool) -> String {
        // It goes with the axis it stands on: the floor with that of the values.
        let axis = axes.first().and_then(|a| a.all(AXIS).find(|n| n.u16(0) == Some(u16::from(floor))));
        let Some(axis) = axis else { return String::new() };
        let after = axis.kids.iter().skip_while(|n| !(n.id == AXIS_LINE && n.u16(0) == Some(3))).skip(1).take_while(|n| n.id != AXIS_LINE);
        let (mut line, mut fill) = (String::new(), String::new());
        for n in after {
            match n.id {
                LINE => line = self.line(n, 0x80_8080),
                AREA => fill = self.fill(&Node { kids: vec![Node { id: AREA, data: n.data.clone(), kids: vec![] }], ..Node::default() }, 0xC0_C0C0),
                GRADIENT => fill = xls_shapes::gradient(&n.data, &self.book.look).unwrap_or(fill),
                _ => {}
            }
        }
        format!("{fill}{line}")
    }

    fn legend(&self, axes: &[&Node], all: &[&Node]) -> String {
        let of_groups = || axes.iter().flat_map(|a| a.all(GROUP)).find_map(|g| g.kid(LEGEND));
        let Some(n) = of_groups().or_else(|| self.chart.kid(LEGEND)) else { return String::new() };
        let at = n.data.get(16).copied();
        let pos = match at {
            Some(0) => "b",
            Some(1) => "tr",
            Some(2) => "t",
            Some(4) => "l",
            _ => "r",
        };
        let gone: String = (all.iter().enumerate())
            .filter(|(_, s)| s.all(0x1043).any(|e| e.u16(0) == Some(0xFFFF) && e.bit(2, 1)))
            .map(|(i, _)| format!("<c:legendEntry><c:idx val=\"{i}\"/><c:delete val=\"1\"/></c:legendEntry>"))
            .collect();
        let part = |i: usize| n.u32(i).and_then(|v| i16::try_from(v).ok());
        let placed = match (at, part(0), part(4), part(8), part(12)) {
            (Some(7), Some(x), Some(y), Some(w), Some(h)) => {
                layout([Some(x), Some(y), x.checked_add(w), y.checked_add(h)]).replace("<c:layoutTarget val=\"outer\"/>", "")
            }
            _ => String::new(),
        };
        let font = n.kid(TEXT).map(|t| self.txpr(t)).unwrap_or_default();
        format!("<c:legend>{}{gone}{placed}<c:overlay val=\"0\"/>{}{font}</c:legend>", val("legendPos", pos), wrap("spPr", &self.boxed(n.kid(FRAME))))
    }

    fn axes(&self, x: &mut String, node: &'a Node, groups: &[&Group<'_>], secondary: bool, series: &[Series<'_>]) {
        let pairs = groups.iter().all(|g| matches!(g.kind, Kind::Scatter | Kind::Bubble));
        let across = groups.iter().any(|g| g.kind == Kind::Bar && g.of.bit(4, 1));
        let along = groups.iter().any(|g| g.deep.is_some_and(|d| self.along(g, d)));
        let find = |of: u16| node.all(AXIS).find(|a| a.u16(0) == Some(of));
        // Dates only where the cells have some.
        let numbers = groups.first().and_then(|g| g.series.first()).and_then(|i| Some((*i, series.get(*i)?.node))).is_some_and(
            |(i, s)| matches!(self.of_series(i, s, 2), Some(Source::Cells(f)) if categories(&f, "", self.wb, self.si).contains("<c:numRef>")),
        );
        let titles: Vec<&Node> = node.all(TEXT).collect();
        let (first, second) = (find(0), find(1));
        let crossing = |of: &Option<&Node>, values: bool| {
            if !values {
                let n = of.and_then(|a| a.kid(0x1020));
                return match n {
                    Some(n) if n.bit(6, 2) => val("crosses", "max"),
                    Some(n) if n.u16(0).unwrap_or(1) > 1 => val("crossesAt", n.u16(0).unwrap_or(1)),
                    _ => val("crosses", "autoZero"),
                };
            }
            match of.and_then(|a| a.kid(VALUE_RANGE)) {
                Some(n) if n.bit(40, 0x80) => val("crosses", "max"),
                Some(n) if !n.bit(40, 0x10) => val("crossesAt", num(power(n, 32))),
                _ => val("crosses", "autoZero"),
            }
        };
        let ids = if secondary { [3, 4] } else { [1, 2] };
        let between = first.and_then(|a| a.kid(0x1020)).map_or(!pairs, |n| n.bit(6, 1));
        let bottom = Side { id: ids[0], cross: ids[1], place: if across { "l" } else { "b" }, values: pairs, dates: numbers, between };
        self.axis(x, first, &bottom, &self.title(&titles, 3), &crossing(&second, true));
        let place = match (across, secondary) {
            (true, false) => "b",
            (true, true) => "t",
            (false, false) => "l",
            (false, true) => "r",
        };
        let left = Side { id: ids[1], cross: ids[0], place, values: true, dates: false, between };
        self.axis(x, second, &left, &self.title(&titles, 2), &crossing(&first, pairs));
        if along && !secondary {
            let depth = Side { id: 5, cross: 1, place: "b", values: false, dates: false, between: false };
            let mut own = String::new();
            self.axis(&mut own, find(2), &depth, &self.title(&titles, 7), &val("crosses", "autoZero"));
            // An axis of series has none of what comes last in one of categories.
            let end = own.find("<c:auto ").unwrap_or(own.len());
            own.truncate(end);
            x.push_str(&own.replacen("<c:catAx>", "<c:serAx>", 1));
            x.push_str("</c:serAx>");
        }
    }

    fn axis(&self, x: &mut String, n: Option<&Node>, side: &Side, title: &str, crosses: &str) {
        let kid = |id: u16| n.and_then(|n| n.kid(id));
        let dates = kid(0x1062).filter(|d| side.dates && !side.values && d.bit(16, 0x10));
        let tag = match (side.values, dates) {
            (true, _) => "valAx",
            (_, Some(_)) => "dateAx",
            _ => "catAx",
        };
        let _ = write!(x, "<c:{tag}>{}<c:scaling>", val("axId", side.id));
        let range = kid(VALUE_RANGE).filter(|_| side.values);
        if range.is_some_and(|r| r.bit(40, 0x20)) {
            x.push_str("<c:logBase val=\"10\"/>");
        }
        let turned = if side.values { range.is_some_and(|r| r.bit(40, 0x40)) } else { kid(0x1020).is_some_and(|c| c.bit(6, 4)) };
        x.push_str(&val("orientation", if turned { "maxMin" } else { "minMax" }));
        if let Some(r) = range {
            for (tag, at, auto) in [("max", 8, 2), ("min", 0, 1)] {
                if !r.bit(40, auto) && r.f64(at).is_some() {
                    x.push_str(&val(tag, num(power(r, at))));
                }
            }
        }
        if let Some(d) = dates {
            for (tag, at, auto) in [("max", 2, 2), ("min", 0, 1)] {
                if let Some(day) = d.u16(at).filter(|_| !d.bit(16, auto)) {
                    x.push_str(&val(tag, day));
                }
            }
        }
        let _ = write!(x, "</c:scaling>{}{}", yes("delete", n.is_none()), val("axPos", side.place));
        // Each line comes after the record that says which it is.
        let (mut own, mut major, mut minor) = (String::new(), String::new(), String::new());
        let mut of = None;
        for k in n.into_iter().flat_map(|n| &n.kids) {
            match (k.id, of) {
                (AXIS_LINE, _) => of = k.u16(0),
                (LINE, Some(0)) => own = self.line(k, 0),
                (LINE, Some(1)) => major = format!("<c:majorGridlines>{}</c:majorGridlines>", wrap("spPr", &self.line(k, 0))),
                (LINE, Some(2)) => minor = format!("<c:minorGridlines>{}</c:minorGridlines>", wrap("spPr", &self.line(k, 0))),
                _ => {}
            }
        }
        let _ = write!(x, "{major}{minor}{title}{}", self.numbers(kid(0x104E).and_then(|f| f.u16(0))));
        let tick = kid(TICK);
        let marks = |at: usize| match tick.and_then(|t| t.data.get(at)).map_or(if at == 0 { 2 } else { 0 }, |b| b & 3) {
            0 => "none",
            1 => "in",
            2 => "out",
            _ => "cross",
        };
        let labels = match tick.and_then(|t| t.data.get(2)) {
            Some(0) => "none",
            Some(1) => "low",
            Some(2) => "high",
            _ => "nextTo",
        };
        let _ = write!(x, "{}{}{}", val("majorTickMark", marks(0)), val("minorTickMark", marks(1)), val("tickLblPos", labels));
        if own.is_empty() {
            own = format!("<a:ln w=\"12700\">{}</a:ln>", solid(0));
        }
        x.push_str(&wrap("spPr", &own));
        let color = tick.filter(|t| !t.bit(24, 1)).and_then(|t| t.u32(4)).map(rgb);
        let turn = tick.filter(|t| !t.bit(24, 0x20)).and_then(|t| t.u16(28));
        let _ = write!(x, "{}{}{crosses}", self.letters(kid(FONT), color, turn), val("crossAx", side.cross));
        match tag {
            "valAx" => {
                x.push_str(&val("crossBetween", if side.between { "between" } else { "midCat" }));
                for (tag, at, auto) in [("majorUnit", 16, 4), ("minorUnit", 24, 8)] {
                    if let Some(step) = range.filter(|r| !r.bit(40, auto)).and_then(|r| r.f64(at)).filter(|s| *s > 0.0) {
                        x.push_str(&val(tag, num(step)));
                    }
                }
            }
            "dateAx" => {
                let d = dates.unwrap_or(self.chart);
                let unit = |at: usize| match d.u16(at) {
                    Some(1) => "months",
                    Some(2) => "years",
                    _ => "days",
                };
                let _ = write!(x, "{}<c:lblOffset val=\"100\"/>", yes("auto", d.bit(16, 0x80)));
                if !d.bit(16, 0x20) {
                    x.push_str(&val("baseTimeUnit", unit(12)));
                }
                for (tag, at, auto) in [("major", 4, 4), ("minor", 8, 8)] {
                    if let Some(step) = d.u16(at).filter(|s| *s > 0 && !d.bit(16, auto)) {
                        let _ = write!(x, "{}{}", val(&format!("{tag}Unit"), step), val(&format!("{tag}TimeUnit"), unit(at + 2)));
                    }
                }
            }
            _ => {
                x.push_str("<c:auto val=\"1\"/><c:lblAlgn val=\"ctr\"/><c:lblOffset val=\"100\"/>");
                if let Some(c) = kid(0x1020) {
                    for (tag, at) in [("tickLblSkip", 2), ("tickMarkSkip", 4)] {
                        if let Some(n) = c.u16(at).filter(|n| *n > 1) {
                            x.push_str(&val(tag, n));
                        }
                    }
                }
                x.push_str("<c:noMultiLvlLbl val=\"0\"/>");
            }
        }
        let _ = write!(x, "</c:{tag}>");
    }
}

/// Which axis it is.
struct Side {
    id: u8,
    cross: u8,
    place: &'static str,
    values: bool,
    /// Its categories are numbers, as dates are.
    dates: bool,
    between: bool,
}

/// A bound of an axis: of a logarithmic one the file has its power of ten.
fn power(n: &Node, at: usize) -> f64 {
    let v = n.f64(at).unwrap_or(0.0);
    let p = if n.bit(40, 0x20) { 10f64.powf(v) } else { v };
    if p.is_finite() { p } else { v }
}

/// How a text is turned: up to 90 degrees against the clock, then with it, or its letters in a column.
fn turned(turn: Option<u16>) -> String {
    match turn {
        Some(255) => "<a:bodyPr rot=\"0\" vert=\"wordArtVert\"/>".into(),
        Some(t @ 0..=90) => format!("<a:bodyPr rot=\"{}\" vert=\"horz\"/>", -i32::from(t) * 60_000),
        Some(t @ 91..=180) => format!("<a:bodyPr rot=\"{}\" vert=\"horz\"/>", (i32::from(t) - 90) * 60_000),
        _ => "<a:bodyPr/>".into(),
    }
}

/// A place in the chart: left, top, right and bottom in parts of 4,000.
fn layout(at: [Option<i16>; 4]) -> String {
    let [Some(l), Some(t), Some(r), Some(b)] = at.map(|v| v.map(|v| f64::from(v) / 4000.0)) else { return String::new() };
    let fits = |v: f64| (0.0..=1.0).contains(&v);
    if !fits(l) || !fits(t) || r <= l || b <= t {
        return String::new();
    }
    format!(
        "<c:layout><c:manualLayout><c:layoutTarget val=\"outer\"/><c:xMode val=\"edge\"/><c:yMode val=\"edge\"/>{}{}{}{}</c:manualLayout></c:layout>",
        val("x", num(l)),
        val("y", num(t)),
        val("w", num((r - l).min(1.0 - l))),
        val("h", num((b - t).min(1.0 - t)))
    )
}

/// From where a chart in three dimensions is seen.
fn view(d: &Node, kind: Kind) -> String {
    let (turn, height) = (d.i16(0).unwrap_or(20), d.i16(2).unwrap_or(15));
    let perspective = d.bit(12, 1);
    let mut x = format!("<c:view3D>{}", val("rotX", height.clamp(-90, 90)));
    if !d.bit(12, 4) && kind != Kind::Pie {
        x.push_str(&val("hPercent", d.u16(6).unwrap_or(100).clamp(5, 500)));
    }
    x.push_str(&val("rotY", turn.rem_euclid(360)));
    if kind != Kind::Pie {
        x.push_str(&val("depthPercent", d.u16(8).unwrap_or(100).clamp(20, 2000)));
    }
    x.push_str(&yes("rAngAx", !perspective && kind != Kind::Pie));
    if perspective {
        x.push_str(&val("perspective", d.i16(4).unwrap_or(30).clamp(0, 120) * 2));
    }
    x + "</c:view3D>"
}

/// What a label shows: the key of the legend, the value, the category, the series, the share and the size.
fn show(what: [bool; 6]) -> String {
    ["showLegendKey", "showVal", "showCatName", "showSerName", "showPercent", "showBubbleSize"].iter().zip(what).map(|(n, v)| yes(n, v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_core::CellRef;
    use gridcraft_model::ChartKind;

    fn words(all: &[u16]) -> Vec<u8> {
        all.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn name(text: &str) -> Vec<u8> {
        let mut data = vec![0, 0, text.len() as u8, 0];
        data.extend(text.bytes());
        data
    }

    fn refs() -> Refs {
        Refs {
            sheets: vec!["Sheet1".into(), "My data".into()],
            own: vec![true, false],
            links: vec![(0, 0, 0), (0, 1, 1), (1, 0, 0), (0, 0, 1)],
            names: vec!["Sales".into()],
        }
    }

    /// Cells of the second sheet, as a reference in a formula.
    fn area(rows: [u16; 2], col: u16) -> Vec<u8> {
        [&[0x3B][..], &words(&[1, rows[0], rows[1], col, col])].concat()
    }

    fn source(what: u8, tokens: &[u8]) -> Vec<u8> {
        [&[what, 2][..], &words(&[0, 0, tokens.len() as u16]), tokens].concat()
    }

    /// The records of a chart of columns with one series, painted plain by Excel 2007.
    fn columns() -> Vec<(u16, Vec<u8>)> {
        let open = || (0x1033, vec![]);
        let close = || (0x1034, vec![]);
        let properties = [&words(&[0x0180, 0, 0])[..], &words(&[0x0181, 0x814F, 0x02BD])].concat();
        let paint = [&words(&[0x23, 0xF00B, 12, 0])[..], &properties].concat();
        vec![
            (0x1002, vec![0; 16]),
            open(),
            (SERIES, words(&[1, 1, 2, 2, 1, 0])),
            open(),
            (SOURCE, source(0, &[])),
            (TEXT_OF_SERIES, name("Visits & co")),
            (SOURCE, source(1, &area([1, 2], 1))),
            (SOURCE, source(2, &area([1, 2], 0))),
            (DATA_FORMAT, words(&[0xFFFF, 0, 0, 0])),
            open(),
            (AREA, words(&[0x6666, 0x99, 0xFFFF, 0xFF, 1, 1, 0x36, 9])),
            (GRADIENT, paint),
            close(),
            (0x1045, words(&[0])),
            close(),
            (AXES, vec![0; 18]),
            open(),
            (AXIS, words(&[0; 9])),
            (AXIS, words(&[1, 0, 0, 0, 0, 0, 0, 0, 0])),
            (GROUP, vec![0; 20]),
            open(),
            (0x1017, words(&[0, 150, 0])),
            close(),
            close(),
            close(),
        ]
    }

    fn tree(records: &[(u16, Vec<u8>)]) -> Tree {
        let mut tree = Tree::new();
        for (id, data) in records {
            tree.add(*id, data.clone());
        }
        tree
    }

    /// A text box in the middle of a chart.
    fn box_over(tree: &mut Tree) {
        let record = |kind: u16, id: u16, body: &[u8]| [&words(&[kind, id, body.len() as u16, 0])[..], body].concat();
        let head = record(202 << 4 | 2, 0xF00A, &[1, 0, 0, 0, 0, 0, 0, 0]);
        let corners = record(0, 0xF010, &words(&[0, 1000, 0, 2000, 0, 3000, 0, 3000, 0]));
        tree.drawing.add(&[&record(0x0F, 0xF004, &[head, corners, record(0, 0xF011, &[])].concat())]);
        tree.drawing.object(6);
    }

    fn placed(at: At, tree: Tree) -> (Workbook, ReadReport) {
        let (mut wb, mut report) = (Workbook::default(), ReadReport::default());
        wb.sheets = [Sheet::new("Sheet1"), Sheet::new("My data")].map(Arc::new).into();
        let refs = refs();
        let book = Book { refs: &refs, look: Look { fonts: &[], palette: &craft_xls::DEFAULT_PALETTE }, formats: &HashMap::new() };
        place(vec![(at, Some(tree))], &book, &mut wb, &mut report);
        (wb, report)
    }

    fn on_a_sheet() -> At {
        At::Sheet(0, (3, Anchor { cell: CellRef::new(4, 1), width: 400.0, height: 200.0, ..Anchor::default() }))
    }

    #[test]
    fn a_chart_is_read_with_its_cells_its_colour_and_what_is_over_it() {
        let mut tree = tree(&columns());
        box_over(&mut tree);
        let (wb, report) = placed(on_a_sheet(), tree);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        let (wb, _) = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap();
        let sheet = wb.sheet(0).unwrap();
        let [chart] = sheet.charts.as_slice() else { panic!("{:?}", sheet.charts) };
        assert_eq!(chart.kind, ChartKind::ColumnClustered);
        assert_eq!((chart.anchor.cell, chart.anchor.width), (CellRef::new(4, 1), 400.0));
        assert_eq!(chart.series.len(), 1);
        assert_eq!(chart.series[0].values, "'My data'!$B$2:$B$3");
        let kept = sheet.preserved.as_ref().unwrap().charts.first().unwrap();
        let xml = String::from_utf8_lossy(&kept.parts[0].data);
        assert!(xml.contains("'My data'!$A$2:$A$3") && xml.contains("Visits &amp; co"), "{xml}");
        assert!(xml.contains("4F81BD") && !xml.contains("666699"), "{xml}");
        let over = crate::chart_shapes(sheet, chart);
        assert_eq!(over.len(), 1);
    }

    #[test]
    fn a_sheet_that_is_only_a_chart_keeps_its_name_and_its_place() {
        let mut tree = tree(&columns());
        box_over(&mut tree);
        let (wb, _) = placed(At::Page { sheet: Box::new(Sheet::new("Chart & co")), before: 1, state: 0 }, tree);
        let (wb, _) = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap();
        let pages = crate::chart_sheets(&wb);
        let [page] = pages.as_slice() else { panic!("{} pages", pages.len()) };
        assert_eq!((page.sheet.name.as_str(), page.before), ("Chart & co", 1));
        assert_eq!(crate::chart_shapes(&page.sheet, &page.sheet.charts[0]).len(), 1);
    }

    #[test]
    fn a_reference_is_told_only_when_it_is_of_this_workbook() {
        let refs = refs();
        let one = |link: u16| [&[0x3A][..], &words(&[link, 4, 2])].concat();
        assert_eq!(refs.formula(&one(0)).as_deref(), Some("Sheet1!$C$5"));
        assert_eq!(refs.formula(&[one(0), one(1), vec![0x10]].concat()).as_deref(), Some("(Sheet1!$C$5,'My data'!$C$5)"));
        assert_eq!(refs.formula(&[0x23, 1, 0, 0, 0]).as_deref(), Some("Sales"));
        // Another workbook, several sheets, one that isn't there, half a reference and a sum.
        for other in [one(2), one(3), one(9), vec![0x3A, 0], [one(0), one(0), vec![0x03]].concat(), vec![0x23, 0, 0, 0, 0]] {
            assert_eq!(refs.formula(&other), None, "{other:?}");
        }
    }

    #[test]
    fn a_damaged_chart_is_left_out_or_read_without_what_is_wrong() {
        let all = columns();
        for cut in 0..all.len() {
            placed(on_a_sheet(), tree(&all[..cut]));
            // Each record cut short, in turn, and with nonsense in it.
            for data in [vec![], all[cut].1.iter().take(3).copied().collect(), vec![0xFF; all[cut].1.len()]] {
                let mut other = all.clone();
                other[cut].1 = data;
                placed(on_a_sheet(), tree(&other));
            }
        }
        let (wb, report) = placed(on_a_sheet(), Tree::new());
        assert!(wb.sheets[0].charts.is_empty());
        assert_eq!(report.left_out.get(&LeftOut::Charts), Some(&1));
        // Many records that never close.
        let mut deep = Tree::new();
        for _ in 0..1000 {
            deep.add(0x1002, vec![]);
            deep.add(0x1033, vec![]);
        }
        placed(on_a_sheet(), deep);
    }
}
