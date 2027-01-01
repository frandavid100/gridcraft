//! What an `.xls` holds that `craft-xls` leaves out: the runs of a text with several formats,
//! links, frozen and split panes, zoom, the page setup, protection, filter criteria and tab
//! colours. A second pass over the Workbook stream ([MS-XLS] 2.1.7), which reads only the records it
//! knows and skips a damaged one. It also counts what neither pass reads.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::sheet::SplitPane;
use gridcraft_model::{
    Anchor, Color, ErrorPrintMode, FilterCriterion, Font, Hyperlink, NotePrintMode, Orientation, PageOrder, PasswordHash, PrintSettings, RichText,
    Sheet, SheetProtection, SheetViewMode, SheetViewZooms, TextRun, Underline, VertAlign, Workbook,
};

use crate::xls_chart::{At, Book, Refs, Tree};
use crate::xls_shapes::{Control, Drawing, Look, Text};
use crate::{LeftOut, ReadReport};

/// The stream `craft-xls` accepts at most.
const MAX_STREAM: u64 = 1 << 30;
const MAX_RECORDS: usize = 50_000_000;
/// Cells the links of a sheet cover at most, and bytes of the links, each cell with its copy.
const MAX_LINK_CELLS: u64 = 65_530;
const MAX_LINK_BYTES: usize = 16 << 20;
/// Formatted runs kept in a workbook, and characters of one text.
const MAX_RUNS: usize = 4_000_000;
const MAX_CHARS: usize = 1 << 20;

const BOF: u16 = 0x0809;
const EOF: u16 = 0x000A;
const CONTINUE: u16 = 0x003C;
const FILEPASS: u16 = 0x002F;

/// The payload of a record and of the `Continue` records after it, read in order. Every read gives
/// `None` past the end.
#[derive(Clone)]
struct Data<'a> {
    parts: Vec<&'a [u8]>,
    part: usize,
    at: usize,
}

impl<'a> Data<'a> {
    fn new(parts: Vec<&'a [u8]>) -> Self {
        Data { parts, part: 0, at: 0 }
    }

    fn settle(&mut self) -> bool {
        let before = self.part;
        while self.parts.get(self.part).is_some_and(|p| self.at >= p.len()) && self.part + 1 < self.parts.len() {
            self.part += 1;
            self.at = 0;
        }
        self.part != before
    }

    fn u8(&mut self) -> Option<u8> {
        self.settle();
        let b = *self.parts.get(self.part)?.get(self.at)?;
        self.at += 1;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.u8()?, self.u8()?]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from(self.u16()?) | u32::from(self.u16()?) << 16)
    }

    fn f64(&mut self) -> Option<f64> {
        let (low, high) = (self.u32()?, self.u32()?);
        Some(f64::from_bits(u64::from(low) | u64::from(high) << 32)).filter(|v| v.is_finite())
    }

    fn skip(&mut self, mut n: usize) -> Option<()> {
        while n > 0 {
            self.settle();
            let here = self.parts.get(self.part)?.len().saturating_sub(self.at);
            if here == 0 {
                return None;
            }
            let step = here.min(n);
            self.at += step;
            n -= step;
        }
        Some(())
    }

    fn left(&self) -> usize {
        let after: usize = self.parts.iter().skip(self.part + 1).map(|p| p.len()).sum();
        self.parts.get(self.part).map_or(0, |p| p.len().saturating_sub(self.at)) + after
    }

    /// The records after the one it is in.
    fn rest(&self) -> &[&'a [u8]] {
        self.parts.get(self.part + 1..).unwrap_or_default()
    }

    /// `n` characters. Where they go on in a `Continue` record, it says again how wide they are.
    fn chars(&mut self, n: usize, mut wide: bool) -> Option<Vec<u16>> {
        if n > MAX_CHARS {
            return None;
        }
        let mut out = Vec::with_capacity(n.min(self.left()));
        while out.len() < n {
            if self.settle() {
                wide = self.u8()? & 1 != 0;
            }
            out.push(if wide { self.u16()? } else { u16::from(self.u8()?) });
        }
        Some(out)
    }

    /// An XLUnicodeString: its length in two bytes, its flags and the characters.
    fn string(&mut self) -> Option<String> {
        let n = usize::from(self.u16()?);
        let wide = self.u8()? & 1 != 0;
        Some(String::from_utf16_lossy(&self.chars(n, wide)?))
    }

    /// UTF-16 of `n` units without what follows a NUL.
    fn utf16(&mut self, n: usize) -> Option<String> {
        if n > self.left() / 2 {
            return None;
        }
        let units = (0..n).map(|_| self.u16()).collect::<Option<Vec<u16>>>()?;
        Some(String::from_utf16_lossy(units.split(|u| *u == 0).next().unwrap_or_default()))
    }

    /// A Ref8U: first and last row, first and last column. `None` when it isn't on the grid.
    fn range(&mut self) -> Option<RangeRef> {
        let (r0, r1, c0, c1) = (self.u16()?, self.u16()?, self.u16()?, self.u16()?);
        (r0 <= r1 && c0 <= c1 && c1 < 256).then(|| RangeRef::new(CellRef::new(r0.into(), c0.into()), CellRef::new(r1.into(), c1.into())))
    }
}

/// The records from `at` on, each with its `Continue` ones.
struct Records<'a> {
    stream: &'a [u8],
    at: usize,
    left: usize,
}

impl<'a> Records<'a> {
    fn raw(&self) -> Option<(u16, &'a [u8], usize)> {
        let head = self.stream.get(self.at..self.at.checked_add(4)?)?;
        let [a, b, c, d] = *head else { return None };
        let end = self.at + 4 + usize::from(u16::from_le_bytes([c, d]));
        Some((u16::from_le_bytes([a, b]), self.stream.get(self.at + 4..end)?, end))
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = (u16, Data<'a>);
    fn next(&mut self) -> Option<Self::Item> {
        self.left = self.left.checked_sub(1)?;
        let (id, data, end) = self.raw()?;
        self.at = end;
        let mut parts = vec![data];
        while let Some((CONTINUE, more, end)) = self.raw() {
            parts.push(more);
            self.at = end;
        }
        Some((id, Data::new(parts)))
    }
}

/// The formatted runs of a shared string: the first character of each, and its font.
type Runs = Vec<(u16, u16)>;

#[derive(Default)]
struct Globals {
    sheets: Vec<BoundSheet>,
    fonts: Vec<Font>,
    palette: Vec<u32>,
    runs: HashMap<u32, Runs>,
    /// The code of each number format.
    formats: HashMap<u16, String>,
    refs: Refs,
    protected: bool,
    password: Option<PasswordHash>,
}

/// What the second pass finds in a conditional format: where it stands among the others, and
/// whether the ones after it are looked at once it is true.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Rule {
    pub priority: Option<u16>,
    pub goes_on: bool,
}

/// Completes `wb`, which has the sheets `craft-xls` read, from the bytes of the file.
pub(crate) fn complete(bytes: &[u8], wb: &mut Workbook, report: &mut ReadReport) {
    let Some(stream) = stream(bytes) else { return };
    let Some(g) = globals(&stream) else {
        report.warn("Links, page setup, panes and other features of this .xls file were not read: it is encrypted.");
        return;
    };
    if g.protected {
        wb.protected_structure = true;
        wb.structure_password = g.password.clone();
    }
    // The last id of the objects, one series for the whole workbook.
    let mut next = wb.sheets.iter().flat_map(|s| s.images.iter().map(|i| i.id).chain(s.shapes.iter().map(|s| s.id))).max().unwrap_or(0);
    let mut charts = vec![];
    let mut before = 0;
    for s in &g.sheets {
        match wb.sheet_index(&s.name).filter(|_| s.kind == 0) {
            Some(si) => {
                before = si + 1;
                if let Some(sheet) = wb.sheet_mut(si) {
                    let own = worksheet(&stream, s.at, &g, &mut next, sheet, report);
                    charts.extend(own.into_iter().map(|(at, tree)| (At::Sheet(si, at), tree)));
                }
            }
            None if s.kind == 2 => {
                let mut page = Sheet::new(s.name.clone());
                let tree = chart_sheet(&stream, s.at, &g, &mut page, report);
                charts.push((At::Page { sheet: Box::new(page), before, state: s.state }, tree));
            }
            None => {}
        }
    }
    // Once every sheet is read, as a chart may show the cells of any.
    let book = Book { refs: &g.refs, look: Look { fonts: &g.fonts, palette: &g.palette }, formats: &g.formats };
    crate::xls_chart::place(charts, &book, wb, report);
}

fn stream(bytes: &[u8]) -> Option<Vec<u8>> {
    let cf = craft_cfb::CompoundFile::open(bytes).ok()?;
    let id = cf.child(0, "Workbook")?;
    cf.read_capped(id, MAX_STREAM).ok()
}

/// `None` when the workbook is encrypted.
fn globals(stream: &[u8]) -> Option<Globals> {
    let mut g = Globals { palette: craft_xls::DEFAULT_PALETTE.to_vec(), ..Globals::default() };
    // The colours of the palette are known once every record is read.
    let mut fonts = vec![];
    let mut kept = 0;
    for (id, mut d) in (Records { stream, at: 0, left: MAX_RECORDS }) {
        match id {
            EOF => break,
            FILEPASS => return None,
            0x0085 => {
                if let Some(s) = bound_sheet(&mut d) {
                    g.sheets.push(s);
                }
            }
            0x0031 => fonts.push(font(&mut d).unwrap_or_default()),
            0x0092 => palette(&mut d, &mut g.palette),
            0x00FC => {
                shared_runs(&mut d, &mut g.runs, &mut kept);
            }
            0x041E => {
                if let (Some(id), Some(code)) = (d.u16(), d.string()) {
                    g.formats.insert(id, code);
                }
            }
            // The books, the sheets of each, and the names, that references say by number.
            0x01AE => {
                d.u16();
                g.refs.own.push(d.left() == 2 && d.u16() == Some(0x0401));
            }
            0x0017 => {
                for _ in 0..d.u16().unwrap_or(0) {
                    let (Some(book), Some(first), Some(last)) = (d.u16(), d.u16(), d.u16()) else { break };
                    g.refs.links.push((book, first, last));
                }
            }
            0x0018 => g.refs.names.push(defined_name(&mut d).unwrap_or_default()),
            0x0012 => g.protected = d.u16() == Some(1),
            0x0013 => g.password = password(&mut d),
            _ => {}
        }
    }
    g.refs.sheets = g.sheets.iter().map(|s| s.name.clone()).collect();
    g.fonts = fonts.into_iter().map(|(f, icv)| Font { color: indexed(icv, &g.palette), ..f }).collect();
    Some(g)
}

/// A sheet as the workbook lists it: where its records are, its state and its kind.
struct BoundSheet {
    at: usize,
    state: u8,
    kind: u8,
    name: String,
}

fn bound_sheet(d: &mut Data<'_>) -> Option<BoundSheet> {
    let at = d.u32()? as usize;
    let (state, kind) = (d.u8()? & 3, d.u8()?);
    let n = usize::from(d.u8()?);
    let wide = d.u8()? & 1 != 0;
    Some(BoundSheet { at, state, kind, name: String::from_utf16_lossy(&d.chars(n, wide)?) })
}

/// The name a Lbl record defines.
fn defined_name(d: &mut Data<'_>) -> Option<String> {
    d.skip(3)?;
    let n = usize::from(d.u8()?);
    d.skip(10)?;
    let wide = d.u8()? & 1 != 0;
    Some(String::from_utf16_lossy(&d.chars(n, wide)?))
}

/// A Font record, and the colour it names.
fn font(d: &mut Data<'_>) -> Option<(Font, u16)> {
    let height = d.u16()?;
    let flags = d.u16()?;
    let icv = d.u16()?;
    let weight = d.u16()?;
    let script = d.u16()?;
    let (underline, family, charset) = (d.u8()?, d.u8()?, d.u8()?);
    d.u8()?;
    let n = usize::from(d.u8()?);
    let wide = d.u8()? & 1 != 0;
    let name = String::from_utf16_lossy(&d.chars(n, wide)?);
    let font = Font {
        name,
        size: f32::from(height) / 20.0,
        bold: weight >= 600,
        italic: flags & 0x02 != 0,
        strike: flags & 0x08 != 0,
        underline: match underline {
            0x01 => Underline::Single,
            0x02 => Underline::Double,
            0x21 => Underline::SingleAccounting,
            0x22 => Underline::DoubleAccounting,
            _ => Underline::None,
        },
        vert: match script {
            1 => VertAlign::Superscript,
            2 => VertAlign::Subscript,
            _ => VertAlign::Baseline,
        },
        family: (family != 0).then_some(family),
        charset: Some(charset).filter(|c| *c > 1),
        ..Font::default()
    };
    Some((font, icv))
}

fn palette(d: &mut Data<'_>, palette: &mut [u32]) {
    let n = usize::from(d.u16().unwrap_or(0));
    for slot in palette.iter_mut().skip(8).take(n) {
        let (Some(r), Some(g), Some(b), Some(_)) = (d.u8(), d.u8(), d.u8(), d.u8()) else { return };
        *slot = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    }
}

fn indexed(icv: u16, palette: &[u32]) -> Color {
    palette.get(usize::from(icv)).map_or(Color::Auto, |rgb| Color::Rgb(*rgb))
}

fn password(d: &mut Data<'_>) -> Option<PasswordHash> {
    d.u16().filter(|h| *h != 0).map(PasswordHash::Legacy)
}

/// The runs of the shared strings that have some.
fn shared_runs(d: &mut Data<'_>, out: &mut HashMap<u32, Runs>, kept: &mut usize) -> Option<()> {
    d.u32()?;
    let n = d.u32()?;
    for i in 0..n {
        let chars = usize::from(d.u16()?);
        let flags = d.u8()?;
        let runs = if flags & 0x08 != 0 { usize::from(d.u16()?) } else { 0 };
        let more = if flags & 0x04 != 0 { d.u32()? as usize } else { 0 };
        if flags & 1 == 0 && d.parts.get(d.part).is_some_and(|p| p.len() - d.at.min(p.len()) >= chars) {
            d.skip(chars)?;
        } else {
            d.chars(chars, flags & 1 != 0)?;
        }
        let mut list = Vec::with_capacity(runs.min(d.left() / 4));
        for _ in 0..runs {
            list.push((d.u16()?, d.u16()?));
        }
        d.skip(more)?;
        *kept += list.len();
        if !list.is_empty() && *kept <= MAX_RUNS {
            out.insert(i, list);
        }
    }
    Some(())
}

/// The runs over `text`. Before the first one, the text is in the cell's font.
fn rich(text: &Arc<str>, runs: &Runs, fonts: &[Font]) -> Option<RichText> {
    // The runs count UTF-16 units, the model characters.
    let mut starts = Vec::with_capacity(runs.len());
    let mut list = runs.iter().peekable();
    let (mut unit, mut chars) = (0usize, 0u32);
    for c in text.chars() {
        while let Some((_, font)) = list.next_if(|(at, _)| usize::from(*at) <= unit) {
            starts.push((chars, *font));
        }
        unit += c.len_utf16();
        chars += 1;
    }
    let mut out = vec![];
    let first = starts.first()?.0;
    if first > 0 {
        out.push(TextRun { len: first, font: None, source: None });
    }
    for (i, (at, font)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(chars, |n| n.0);
        // There is no font 4: from it on they count from one.
        let index = usize::from(*font).checked_sub(usize::from(*font > 4)).filter(|_| *font != 4);
        if end > *at {
            out.push(TextRun { len: end - at, font: index.and_then(|i| fonts.get(i)).cloned(), source: None });
        }
    }
    RichText::new(text.clone(), out)
}

/// What the records of a sheet say before it is known whether all of it counts.
#[derive(Default)]
struct Found {
    fit: Option<(u16, u16)>,
    fit_on: bool,
    frozen: bool,
    pane: Option<[u16; 5]>,
    selected: BTreeMap<u8, CellRef>,
    page_break_view: bool,
    zoom: Option<u16>,
    /// The zoom of each view, as Window2 has it.
    views: (u16, u16),
    protected: bool,
    objects: bool,
    scenarios: bool,
    password: Option<PasswordHash>,
    allowed: Option<u32>,
    filters: Vec<(u32, Option<FilterCriterion>)>,
    links: Vec<(RangeRef, Hyperlink)>,
    tips: HashMap<RangeRef, String>,
    /// The rules of each conditional format, by its number in the file.
    formats: Vec<(u16, Vec<Rule>)>,
    pictures: u32,
    drawing: Drawing,
}

/// Completes a sheet. Gives its charts, each with its id and its place.
fn worksheet(
    stream: &[u8],
    at: usize,
    g: &Globals,
    next: &mut u32,
    sheet: &mut Sheet,
    report: &mut ReadReport,
) -> Vec<((u32, Anchor), Option<Tree>)> {
    let mut f = Found::default();
    let mut depth = 0u32;
    // A chart comes after the object that holds it.
    let mut trees: HashMap<usize, Tree> = HashMap::new();
    for (id, mut d) in (Records { stream, at, left: MAX_RECORDS }) {
        match id {
            BOF => {
                depth += 1;
                if depth == 2 {
                    trees.entry(f.drawing.records.len()).or_insert_with(Tree::new);
                }
            }
            EOF if depth <= 1 => break,
            EOF => depth -= 1,
            _ if depth > 1 => {
                if let Some(tree) = trees.get_mut(&f.drawing.records.len()).filter(|_| depth == 2) {
                    in_chart(tree, id, &mut d);
                }
            }
            0x00FD => shared_cell(&mut d, g, sheet).unwrap_or_default(),
            _ => record(id, &mut d, g, sheet, &mut f, report).unwrap_or_default(),
        }
    }
    let charts = finish(f, g, next, sheet, report);
    let placed: Vec<_> = charts.into_iter().map(|(at, id, anchor)| ((id, anchor), trees.remove(&at))).collect();
    // The ones no shape of the drawing holds.
    report.leave(LeftOut::Charts, trees.len() as u32);
    placed
}

/// The records of a sheet that is only a chart, and how its page is set up.
fn chart_sheet(stream: &[u8], at: usize, g: &Globals, page: &mut Sheet, report: &mut ReadReport) -> Option<Tree> {
    let mut tree = Tree::new();
    let mut f = Found::default();
    let mut depth = 0u32;
    for (id, mut d) in (Records { stream, at, left: MAX_RECORDS }) {
        match id {
            BOF => depth += 1,
            EOF if depth <= 1 => break,
            EOF => depth -= 1,
            _ if depth > 1 => {}
            0x0014 | 0x0015 | 0x0026..=0x0029 | 0x00A1 | 0x089C => record(id, &mut d, g, page, &mut f, report).unwrap_or_default(),
            _ => in_chart(&mut tree, id, &mut d),
        }
    }
    Some(tree)
}

/// One record of a chart: of what is drawn over it, or its own.
fn in_chart(tree: &mut Tree, id: u16, d: &mut Data<'_>) {
    match id {
        0x00EC => tree.drawing.add(&d.parts),
        0x01B6 => {
            if let Some(text) = shape_text(d) {
                tree.drawing.texts.insert(tree.drawing.records.len(), text);
            }
            tree.drawing.go_on(d.rest());
        }
        0x005D => {
            if d.u32() == Some(0x0012_0015)
                && let Some(kind) = d.u16()
            {
                tree.drawing.object(kind);
            }
            tree.drawing.go_on(d.parts.get(1..).unwrap_or_default());
        }
        _ => tree.add(id, d.parts.concat()),
    }
}

/// A LabelSst record: a cell with a shared string.
fn shared_cell(d: &mut Data<'_>, g: &Globals, sheet: &mut Sheet) -> Option<()> {
    if g.runs.is_empty() {
        return None;
    }
    let at = CellRef::new(d.u16()?.into(), d.u16()?.into());
    d.u16()?;
    let runs = g.runs.get(&d.u32()?)?;
    let cell = sheet.cells.get_mut(at)?;
    if let Value::Text(text) = &cell.value {
        cell.rich = rich(text, runs, &g.fonts).map(Arc::new);
    }
    Some(())
}

/// One record of a sheet. `None` when it is shorter than it should: what it says is left as it was.
fn record(id: u16, d: &mut Data<'_>, g: &Globals, sheet: &mut Sheet, f: &mut Found, report: &mut ReadReport) -> Option<()> {
    let print = &mut sheet.print;
    match id {
        0x00EC => f.drawing.add(&d.parts),
        0x01B6 => {
            if let Some(text) = shape_text(d) {
                f.drawing.texts.insert(f.drawing.records.len(), text);
            }
            f.drawing.go_on(d.rest());
        }
        // Page setup.
        0x0014 if d.left() > 2 => print.header = d.string()?.chars().take(255).collect(),
        0x0015 if d.left() > 2 => print.footer = d.string()?.chars().take(255).collect(),
        0x0026..=0x0029 => {
            let inches = d.f64()?.clamp(0.0, 50.0) as f32;
            *print.margins.get_mut(usize::from(id - 0x26))? = inches;
        }
        0x002A => print.headings = d.u16()? != 0,
        0x002B => print.gridlines = d.u16()? != 0,
        0x0083 => print.center_h = d.u16()? != 0,
        0x0084 => print.center_v = d.u16()? != 0,
        0x001A | 0x001B => {
            let n = d.u16()?;
            let breaks = if id == 0x1B { &mut print.row_breaks } else { &mut print.col_breaks };
            for _ in 0..n {
                let at = u32::from(d.u16()?);
                d.skip(4)?;
                if at > 0 && (id == 0x1B || at < 256) {
                    breaks.push(at);
                }
            }
            breaks.sort_unstable();
            breaks.dedup();
        }
        0x00A1 => f.fit = setup(d, print),
        0x089C => header_footer(d, print)?,
        0x0081 => {
            let flags = d.u16()?;
            sheet.summary_below = flags & 0x40 != 0;
            sheet.summary_right = flags & 0x80 != 0;
            f.fit_on = flags & 0x100 != 0;
        }
        // The view.
        0x023E => {
            let flags = d.u16()?;
            f.frozen = flags & 0x08 != 0;
            f.page_break_view = flags & 0x800 != 0;
            sheet.show_outline_symbols = flags & 0x80 != 0;
            sheet.view_top_left = CellRef::new(d.u16()?.into(), d.u16()?.into());
            d.skip(4)?;
            f.views = (d.u16()?, d.u16()?);
        }
        0x00A0 => {
            let (n, of) = (u32::from(d.u16()?), u32::from(d.u16()?));
            f.zoom = (n * 100).checked_div(of).filter(|z| (10..=400).contains(z)).map(|z| z as u16);
        }
        0x0041 => f.pane = Some([d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?]),
        0x001D => {
            let pane = d.u8()?;
            f.selected.insert(pane, CellRef::new(d.u16()?.into(), d.u16()?.into()));
        }
        0x0862 => sheet.tab_color = tab_color(d, &g.palette),
        // Protection.
        0x0012 => f.protected = d.u16()? == 1,
        0x0013 => f.password = password(d),
        0x0063 => f.objects = d.u16()? == 1,
        0x00DD => f.scenarios = d.u16()? == 1,
        0x0867 => {
            d.skip(12)?;
            if d.u16()? == 2 {
                d.skip(5)?;
                f.allowed = Some(d.u32()?);
            }
        }
        0x009E => {
            let column = d.u16()?;
            f.filters.push((column.into(), criterion(d)));
        }
        // AutoFilter12: what the older record can't say of a column.
        0x087E => {
            d.skip(12)?;
            let column = u32::from(d.u16()?);
            if !f.filters.iter().any(|(c, _)| *c == column) {
                f.filters.push((column, None));
            }
        }
        0x01B8 => {
            let range = d.range()?;
            match link(d) {
                Some(l) => f.links.push((range, l)),
                None => report.leave(LeftOut::Links, 1),
            }
        }
        0x0800 => {
            d.u16()?;
            let range = d.range()?;
            let tip = d.utf16(d.left() / 2)?;
            f.tips.insert(range, tip.chars().take(255).collect());
        }
        0x01B0 => {
            d.u16()?;
            // The bit under the number says that it needs calculating.
            f.formats.push((d.u16()? >> 1, vec![]));
        }
        0x01B1 => f.formats.last_mut()?.1.push(Rule::default()),
        0x087B => {
            d.skip(12)?;
            let twelve = d.u32()? != 0;
            let number = d.u16()?;
            if !twelve {
                let rule = usize::from(d.u16()?);
                d.skip(2)?;
                let priority = d.u16()?;
                let flags = d.u8()?;
                let rules = &mut f.formats.iter_mut().find(|(n, _)| *n == number)?.1;
                *rules.get_mut(rule)? = Rule { priority: Some(priority), goes_on: flags & 0x02 == 0 };
            }
        }
        0x087A => report.leave(LeftOut::ConditionalFormats, 1),
        0x00B0 => report.leave(LeftOut::PivotTables, 1),
        0x005D => {
            let _ = object(d, f, &g.refs, &sheet.name);
            f.drawing.go_on(d.parts.get(1..)?);
        }
        _ => {}
    }
    Some(())
}

/// A Setup record. Gives the pages to fit the sheet to, for when that is on.
fn setup(d: &mut Data<'_>, print: &mut PrintSettings) -> Option<(u16, u16)> {
    let (paper, scale, first, wide, tall, flags) = (d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?, d.u16()?);
    let on = |bit: u16| flags & bit != 0;
    print.page_order = if on(0x01) { PageOrder::parse("overThenDown").unwrap_or_default() } else { PageOrder::default() };
    // Without a printer these are unset.
    if !on(0x04) {
        if let Some(name) = crate::tables::paper_name(paper.into()) {
            print.paper = name.to_string();
        }
        if !on(0x40) && !on(0x02) {
            print.orientation = Orientation::Landscape;
        }
        print.scale = if scale == 0 { 100 } else { scale.clamp(10, 400) };
    }
    print.black_and_white = on(0x08).then_some(true);
    print.draft = on(0x10);
    if on(0x20) {
        print.note_print_mode = NotePrintMode::parse(if on(0x200) { "atEnd" } else { "asDisplayed" });
    }
    print.error_print_mode = match flags >> 10 & 3 {
        1 => ErrorPrintMode::parse("blank"),
        2 => ErrorPrintMode::parse("dash"),
        3 => ErrorPrintMode::parse("NA"),
        _ => None,
    };
    if on(0x80) {
        print.first_page_number = Some(first.into());
    }
    d.skip(4)?;
    let (header, footer) = (d.f64()?, d.f64()?);
    for (slot, inches) in print.margins.iter_mut().skip(4).zip([header, footer]) {
        *slot = inches.clamp(0.0, 50.0) as f32;
    }
    Some((wide, tall))
}

/// The headers and footers of the first and the even pages.
fn header_footer(d: &mut Data<'_>, print: &mut PrintSettings) -> Option<()> {
    d.skip(12)?;
    // One of a custom view says which.
    let mut view = 0;
    for _ in 0..16 {
        view |= d.u8()?;
    }
    if view != 0 {
        return None;
    }
    let flags = d.u16()?;
    let sizes = [d.u16()?, d.u16()?, d.u16()?, d.u16()?];
    print.different_odd_even = flags & 1 != 0;
    print.different_first = flags & 2 != 0;
    print.hf_scale_with_doc = flags & 4 != 0;
    print.hf_align_with_margins = flags & 8 != 0;
    for (slot, n) in [&mut print.even_header, &mut print.even_footer, &mut print.first_header, &mut print.first_footer].into_iter().zip(sizes) {
        if n > 0 {
            *slot = d.string()?.chars().take(255).collect();
        }
    }
    Some(())
}

fn tab_color(d: &mut Data<'_>, palette: &[u32]) -> Option<Color> {
    d.skip(12)?;
    let size = d.u32()?;
    let plain = (d.u32()? & 0x7F) as u16;
    let plain = Some(plain).filter(|c| (8..64).contains(c)).map(|c| indexed(c, palette));
    if size < 0x28 {
        return plain;
    }
    d.u32()?;
    let kind = d.u32()?;
    let value = d.u32()?;
    let tint = d.f64()?;
    match kind {
        2 => {
            let [r, g, b, _] = value.to_le_bytes();
            Some(Color::rgb(r, g, b))
        }
        3 => Some(Color::Theme(u8::try_from(value).ok()?, (tint.clamp(-1.0, 1.0) * 1000.0).round() as i16)),
        _ => plain,
    }
}

/// The criterion of an AutoFilter record. `None` for one that has no place in the model.
fn criterion(d: &mut Data<'_>) -> Option<FilterCriterion> {
    let flags = d.u16()?;
    if flags & 0x10 != 0 {
        return Some(FilterCriterion::Top10 { bottom: flags & 0x20 == 0, percent: flags & 0x40 != 0, count: u32::from(flags >> 7) });
    }
    let operands = [operand(d)?, operand(d)?];
    let mut found = vec![];
    for o in operands {
        found.push(match o {
            Operand::None => continue,
            Operand::Is(op, value) => (op, value),
            Operand::Text(op, n) => {
                let wide = d.u8()? & 1 != 0;
                (op, String::from_utf16_lossy(&d.chars(n, wide)?))
            }
            Operand::Blank => ("=", String::new()),
            Operand::NoBlank => ("<>", String::new()),
        });
    }
    let mut found = found.into_iter().map(|(op, value)| (op.to_string(), value));
    let (a, b) = (found.next()?, found.next());
    if b.is_none() && a.0 == "=" && !a.1.contains(['*', '?', '~']) {
        let blanks = a.1.is_empty();
        return Some(FilterCriterion::Values { values: if blanks { vec![] } else { vec![a.1] }, blanks, identities: vec![] });
    }
    Some(FilterCriterion::Custom { a, b, and: flags & 3 == 0 })
}

enum Operand {
    None,
    Is(&'static str, String),
    /// Text of so many characters, after both operands.
    Text(&'static str, usize),
    Blank,
    NoBlank,
}

/// An AFDOper.
fn operand(d: &mut Data<'_>) -> Option<Operand> {
    let kind = d.u8()?;
    let op = match d.u8()? {
        1 => "<",
        3 => "<=",
        4 => ">",
        5 => "<>",
        6 => ">=",
        _ => "=",
    };
    let value = [d.u32()?, d.u32()?];
    let number = |n: f64| gridcraft_core::number_to_text(n);
    Some(match kind {
        0x02 => {
            let v = value[0];
            let n = if v & 2 != 0 { f64::from(v as i32 >> 2) } else { f64::from_bits(u64::from(v & !3) << 32) };
            Operand::Is(op, number(if v & 1 != 0 { n / 100.0 } else { n }))
        }
        0x04 => Operand::Is(op, number(f64::from_bits(u64::from(value[0]) | u64::from(value[1]) << 32))),
        0x06 => Operand::Text(op, (value[1] & 0xFF) as usize),
        0x08 => {
            let [v, error, ..] = value[0].to_le_bytes();
            let word = match (error, v) {
                (0, 0) => "FALSE",
                (0, _) => "TRUE",
                (_, 0x00) => "#NULL!",
                (_, 0x07) => "#DIV/0!",
                (_, 0x0F) => "#VALUE!",
                (_, 0x17) => "#REF!",
                (_, 0x1D) => "#NAME?",
                (_, 0x24) => "#NUM!",
                _ => "#N/A",
            };
            Operand::Is(op, word.to_string())
        }
        0x0C => Operand::Blank,
        0x0E => Operand::NoBlank,
        _ => Operand::None,
    })
}

const URL_MONIKER: [u8; 16] = [0xE0, 0xC9, 0xEA, 0x79, 0xF9, 0xBA, 0xCE, 0x11, 0x8C, 0x82, 0x00, 0xAA, 0x00, 0x4B, 0xA9, 0x0B];
const FILE_MONIKER: [u8; 16] = [0x03, 0x03, 0, 0, 0, 0, 0, 0, 0xC0, 0, 0, 0, 0, 0, 0, 0x46];

/// A Hyperlink Object ([MS-OSHARED] 2.3.7.1).
fn link(d: &mut Data<'_>) -> Option<Hyperlink> {
    d.skip(16)?;
    d.u32()?;
    let flags = d.u32()?;
    let on = |bit: u32| flags & bit != 0;
    let string = |d: &mut Data<'_>| {
        let n = d.u32()? as usize;
        d.utf16(n)
    };
    if on(0x10) {
        string(d)?;
    }
    if on(0x80) {
        string(d)?;
    }
    let mut target = match (on(0x01), on(0x100)) {
        (true, true) => string(d)?,
        (true, false) => moniker(d)?,
        _ => String::new(),
    };
    let external = !target.is_empty();
    if on(0x08) {
        let place = string(d)?;
        let place = place.trim_start_matches('#');
        if external && !place.is_empty() {
            target.push('#');
        }
        target.push_str(place);
    }
    (!target.is_empty() && target.len() <= 8192).then_some(Hyperlink { target, tooltip: None, external, auto_pasted: false })
}

fn moniker(d: &mut Data<'_>) -> Option<String> {
    let mut id = [0u8; 16];
    for b in &mut id {
        *b = d.u8()?;
    }
    if id == URL_MONIKER {
        let n = d.u32()? as usize;
        // A moniker may have its own id and flags after the address.
        let start = d.clone();
        let url = d.utf16(n / 2)?;
        *d = start;
        d.skip(n)?;
        return Some(url);
    }
    if id != FILE_MONIKER {
        return None;
    }
    let up = usize::from(d.u16()?);
    let n = d.u32()? as usize;
    if n > d.left() {
        return None;
    }
    let short: Vec<u8> = (0..n).map(|_| d.u8()).collect::<Option<_>>()?;
    let short: String = short.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect();
    d.skip(24)?;
    let mut path = short;
    if d.u32()? > 0 {
        let bytes = d.u32()? as usize;
        d.u16()?;
        path = d.utf16(bytes / 2)?;
    }
    // The folders to go up to are counted apart when the path doesn't have them.
    if up > 0 && up < 100 && !path.starts_with("..") {
        path = "..\\".repeat(up) + &path;
    }
    Some(path)
}

/// An Obj record: what kind of object the last shape of the drawing is.
fn object(d: &mut Data<'_>, f: &mut Found, refs: &Refs, sheet: &str) -> Option<()> {
    if (d.u16()?, d.u16()?) != (0x15, 0x12) {
        return None;
    }
    let kind = d.u16()?;
    d.u16()?;
    let flags = d.u16()?;
    // The button of a filter or of a list of allowed values.
    if flags & 0x0100 != 0 {
        return None;
    }
    f.pictures += u32::from(kind == 0x08);
    if let Some(control) = d.parts.first().and_then(|all| control(kind, flags, all.get(22..)?, refs, sheet)) {
        f.drawing.controls.insert(f.drawing.records.len(), control);
    }
    f.drawing.object(kind);
    Some(())
}

/// What the parts of an Obj record after its first say of a form control ([MS-XLS] 2.4.181).
/// `None` for another object, and for a control with something that would be lost.
fn control(kind: u16, flags: u16, parts: &[u8], refs: &Refs, sheet: &str) -> Option<Control> {
    if !matches!(kind, 0x07 | 0x0B | 0x0C | 0x0E | 0x10..=0x14) {
        return None;
    }
    // A formula: its length, four unused bytes and the tokens. Cells that are gone are no cells.
    let cells = |formula: &[u8]| {
        let mut d = Data::new(vec![formula]);
        let n = usize::from(d.u16()? & 0x7FFF);
        let tokens = formula.get(6..6 + n)?;
        match tokens.first()? & 0x1F | 0x20 {
            0x2A | 0x2B | 0x3C | 0x3D => Some(None),
            _ => refs.of_object(tokens, sheet).map(Some),
        }
    };
    let mut c = Control { locked: flags & 0x01 != 0, print: flags & 0x10 != 0, ..Control::default() };
    let mut d = Data::new(vec![parts]);
    while let (Some(id), Some(size)) = (d.u16(), d.u16()) {
        let body = parts.get(d.at..)?;
        let mut part = Data::new(vec![body]);
        match id {
            0x00 => break,
            // The numbers of a slider, a spin button or a list.
            0x0C => {
                part.skip(4)?;
                for n in &mut c.numbers {
                    *n = u32::try_from(part.u16()? as i16).unwrap_or(0);
                }
                c.horizontal = part.u16()? != 0;
            }
            0x0E | 0x14 if size > 0 => c.link = cells(body)?,
            0x11 => {
                part.skip(2)?;
                c.first = part.u16()? != 0;
            }
            0x12 => c.state = part.u16()?,
            // A list, the last part, whose size says something else.
            0x13 => {
                let n = usize::from(part.u16()?);
                if n > 0 {
                    c.items = cells(body.get(2..)?)?;
                    part.skip(n)?;
                }
                part.skip(2)?;
                c.state = part.u16()?;
                // With entries of its own, or several chosen.
                return (part.u16()? & 0x32 == 0).then_some(c);
            }
            _ => {}
        }
        d.skip(size.into())?;
    }
    Some(c)
}

/// A TxO record: the text of a shape. Its first part says how long it is, the next one is the text
/// and the last its fonts.
fn shape_text(d: &mut Data<'_>) -> Option<Text> {
    let flags = d.u16()?;
    d.skip(8)?;
    let (chars, runs) = (usize::from(d.u16()?), usize::from(d.u16()?) / 8);
    d.skip(4)?;
    if chars == 0 {
        return None;
    }
    let text = String::from_utf16_lossy(&d.chars(chars, false)?);
    let mut fonts = vec![];
    for _ in 0..runs {
        let (Some(at), Some(font), Some(())) = (d.u16(), d.u16(), d.skip(4)) else { break };
        fonts.push((at, font));
    }
    Some(Text { text, runs: fonts, flags })
}

/// The cropped pictures of a drawing: the column and row each starts at, and what is cut from its
/// left, top, right and bottom, in thousandths of a percent. An Office drawing is a tree of
/// records: version and instance, type, length and content.
fn crops(records: &[u8], depth: usize, out: &mut Vec<([u16; 2], [i64; 4])>) {
    let word = |b: &[u8], at: usize| Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]));
    let mut rest = records;
    let (mut crop, mut at) = ([0i64; 4], None);
    while let (Some(kind), Some(id), Some(low), Some(high)) = (word(rest, 0), word(rest, 2), word(rest, 4), word(rest, 6)) {
        let after = rest.get(8..).unwrap_or_default();
        let (body, next) = after.split_at((usize::from(low) | usize::from(high) << 16).min(after.len()));
        match id {
            // Properties, of six bytes each: number and value.
            0xF00B => {
                for p in body.chunks_exact(6).take(usize::from(kind >> 4)) {
                    let (Some(number), Some(low), Some(high)) = (word(p, 0), word(p, 2), word(p, 4)) else { continue };
                    let side = match number & 0x3FFF {
                        0x0100 => 1,
                        0x0101 => 3,
                        0x0102 => 0,
                        0x0103 => 2,
                        _ => continue,
                    };
                    let part = f64::from(i32::from(high as i16) << 16 | i32::from(low)) / 65536.0;
                    if let Some(slot) = crop.get_mut(side) {
                        *slot = (part * 100_000.0).round() as i64;
                    }
                }
            }
            0xF010 => at = word(body, 2).zip(word(body, 6)),
            _ if kind & 0x0F == 0x0F && depth < 16 => crops(body, depth + 1, out),
            _ => {}
        }
        rest = next;
    }
    if let Some((col, row)) = at.filter(|_| crop != [0; 4]) {
        out.push(([col, row], crop));
    }
}

/// Puts in the sheet what several records say together. Gives the places of its charts.
fn finish(mut f: Found, g: &Globals, next: &mut u32, sheet: &mut Sheet, report: &mut ReadReport) -> Vec<(usize, u32, Anchor)> {
    if f.fit_on {
        sheet.print.fit_to = Some(f.fit.unwrap_or((1, 1)));
    }
    view(&f, sheet);
    if f.protected {
        // The bits of what stays allowed ([MS-XLS] 2.5.119). Without them, only selecting is.
        let allowed = f.allowed.unwrap_or(0x4400);
        let can = |bit: u32| allowed & bit != 0;
        sheet.protection = Some(SheetProtection {
            password: f.password.take(),
            legacy_password_hash: None,
            edit_objects: !f.objects,
            edit_scenarios: !f.scenarios,
            format_cells: can(0x04),
            format_columns: can(0x08),
            format_rows: can(0x10),
            insert_columns: can(0x20),
            insert_rows: can(0x40),
            insert_hyperlinks: can(0x80),
            delete_columns: can(0x100),
            delete_rows: can(0x200),
            select_locked: can(0x400),
            sort: can(0x800),
            autofilter: can(0x1000),
            select_unlocked: can(0x4000),
        });
    }
    match &mut sheet.autofilter {
        Some(filter) => {
            let width = filter.range.width();
            for (column, criterion) in f.filters {
                match criterion.filter(|_| column < width) {
                    Some(c) => filter.criteria.push((column, c)),
                    None => report.leave(LeftOut::Filters, 1),
                }
            }
        }
        None => report.leave(LeftOut::Filters, f.filters.len() as u32),
    }
    let (mut cells, mut bytes) = (0u64, 0usize);
    for (range, mut link) in f.links {
        link.tooltip = f.tips.get(&range).cloned().filter(|t| !t.is_empty());
        cells = cells.saturating_add(range.count());
        bytes = bytes.saturating_add(link.target.len().saturating_mul(usize::try_from(range.count()).unwrap_or(usize::MAX)));
        if cells > MAX_LINK_CELLS || bytes > MAX_LINK_BYTES {
            report.leave(LeftOut::Links, 1);
            continue;
        }
        for at in range.iter() {
            sheet.hyperlinks.insert(at, link.clone());
        }
    }
    let rules: Vec<Rule> = f.formats.into_iter().flat_map(|(_, rules)| rules).collect();
    if rules.len() == sheet.cond_formats.len() {
        for (format, rule) in sheet.cond_formats.iter_mut().zip(&rules) {
            format.stop_if_true = !rule.goes_on;
        }
        if rules.iter().all(|r| r.priority.is_some()) {
            for (format, rule) in sheet.cond_formats.iter_mut().zip(&rules) {
                format.priority = rule.priority.unwrap_or_default().into();
            }
        }
    }
    report.leave(LeftOut::Images, f.pictures.saturating_sub(sheet.images.len() as u32));
    let mut cropped = vec![];
    crops(&f.drawing.records, 0, &mut cropped);
    for ([col, row], crop) in cropped {
        let at = CellRef::new(row.into(), col.into());
        if let Some(image) = sheet.images.iter_mut().find(|i| i.anchor.cell == at && i.source.0.is_none()) {
            image.source = crate::drawing::Keeper::cropped(image, crop);
        }
    }
    let look = Look { fonts: &g.fonts, palette: &g.palette };
    let (lost, charts) = crate::xls_shapes::read(&f.drawing, &look, sheet, next);
    report.leave(LeftOut::Shapes, lost.shapes);
    report.leave(LeftOut::Controls, lost.controls);
    charts
}

fn view(f: &Found, sheet: &mut Sheet) {
    let zoom = |z: u16| Some(z).filter(|z| (10..=400).contains(z));
    sheet.view = if f.page_break_view { SheetViewMode::PageBreakPreview } else { SheetViewMode::Normal };
    let (breaks, normal) = (zoom(f.views.0), zoom(f.views.1));
    sheet.view_zooms = SheetViewZooms { normal, page_layout: None, page_break_preview: breaks };
    sheet.zoom = f.zoom.unwrap_or(100);
    let mut active = 3;
    if let Some([x, y, top, left, pane]) = f.pane {
        active = u8::try_from(pane).unwrap_or(3);
        let first = CellRef::new(top.into(), left.into());
        if f.frozen {
            if (x, y) != (0, 0) {
                sheet.freeze = Some((y.into(), x.into()));
                // A pane that isn't split in one direction doesn't say where it starts there.
                let at = sheet.view_top_left;
                sheet.view_top_left = CellRef::new(if y > 0 { first.row } else { at.row }, if x > 0 { first.col } else { at.col });
            }
        } else if (x, y) != (0, 0) {
            let name = ["bottomRight", "topRight", "bottomLeft", "topLeft"].get(usize::from(pane)).map(|n| (*n).to_string());
            let at = |v: u16| (v > 0).then_some(f64::from(v));
            sheet.split_pane = Some(SplitPane { x: at(x), y: at(y), top_left: Some(first), active_pane: name });
        }
    }
    if let Some(at) = f.selected.get(&active).or_else(|| f.selected.values().next()) {
        sheet.view_active = *at;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_is_read_with_the_place_of_its_picture() {
        let record =
            |kind: u16, id: u16, body: &[u8]| [&kind.to_le_bytes()[..], &id.to_le_bytes(), &(body.len() as u32).to_le_bytes(), body].concat();
        let property = |id: u16, value: i32| [&id.to_le_bytes()[..], &value.to_le_bytes()].concat();
        let options = record(0x33, 0xF00B, &[property(0x0100, 0x4000), property(0x0103, -0x2000), property(0x4104, 1)].concat());
        let anchor: Vec<u8> = [2u16, 3, 0, 7, 0, 5, 0, 9, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let shape = record(0x0F, 0xF004, &[options, record(0, 0xF010, &anchor)].concat());
        let drawing = record(0x0F, 0xF002, &record(0x0F, 0xF003, &shape));
        let mut found = vec![];
        crops(&drawing, 0, &mut found);
        assert_eq!(found, [([3, 7], [0, 25_000, -12_500, 0])]);
        for damaged in [&[][..], &[0xFF; 9], &drawing[..40]] {
            crops(damaged, 0, &mut vec![]);
        }

        let image = gridcraft_model::Image {
            id: 1,
            anchor: gridcraft_model::Anchor {
                cell: CellRef::new(7, 3),
                dx: 0.0,
                dy: 0.0,
                width: 100.0,
                height: 50.0,
                mode: gridcraft_model::AnchorMode::MoveAndSize,
            },
            data: Arc::new(vec![1]),
            mime: "image/png".into(),
            alt: String::new(),
            source: Default::default(),
        };
        let source = crate::drawing::Keeper::cropped(&image, [0, 25_000, 0, 10]);
        let xml = &source.0.as_ref().unwrap().xml;
        assert!(xml.contains("<a:blip/><a:srcRect t=\"25000\" b=\"10\"/><a:stretch>"), "{xml}");
        assert!(xml.contains("cx=\"952500\" cy=\"476250\""), "{xml}");
    }
}
