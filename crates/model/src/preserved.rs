//! File content GridCraft does not model, carried through unchanged so that saving a workbook
//! never silently drops it (XLSX pass-through: custom XML, external links, connections, query
//! tables, form controls, OLE objects, chart sheets, and the original XML of embedded charts).
//!
//! The data is opaque to everything except the file-format crate: the model only holds it, so a
//! sheet's kept content disappears with the sheet. Only workbook chart-sheet graphs are also
//! retained in native JSON; other unmodelled content remains XLSX-only.

use std::borrow::Cow;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub(crate) mod chart_sheets;

use crate::features::{Anchor, Chart, Image, PivotTable, Shape};
use crate::sheet::Visibility;
use crate::style::Style;

/// Most opaque bytes retained for one workbook (also the XLSX pass-through limit).
pub const MAX_PRESERVED_BYTES: usize = 256 * 1024 * 1024;
/// Largest individual opaque package part.
pub const MAX_PRESERVED_PART_BYTES: usize = 64 * 1024 * 1024;
/// Most retained package parts.
pub const MAX_PRESERVED_PARTS: usize = 4096;
/// Most relationships of one owner (also the limit for one XLSX relationships part).
pub const MAX_PRESERVED_RELS: usize = 10_000;
/// Longest chain of relationships followed from an owner (also the XLSX pass-through limit).
pub const MAX_PRESERVED_CHAIN: usize = 16;

/// Relationship kinds rewritten by GridCraft or dependent on rewritten content.
pub const REWRITTEN_RELATIONSHIPS: &[&str] = &[
    "officedocument",
    "core-properties",
    "extended-properties",
    "worksheet",
    "chartsheet",
    "dialogsheet",
    "xlmacrosheet",
    "drawing",
    "chart",
    "chartex",
    "chartstyle",
    "chartcolorstyle",
    "chartusershapes",
    "table",
    "pivottable",
    "pivotcachedefinition",
    "pivotcacherecords",
    "comments",
    "vmldrawing",
    "threadedcomment",
    "person",
    "sharedstrings",
    "styles",
    "theme",
    "sheetmetadata",
    "calcchain",
    "vbaproject",
    "rdrichvalue",
    "rdrichvaluestructure",
    "rdrichvaluetypes",
    "rdrichvaluewebimage",
    "rdarray",
    "rdsupportingpropertybag",
    "rdsupportingpropertybagstructure",
    "richvaluerel",
    "slicer",
    "slicercache",
    "timeline",
    "timelinecache",
];

/// Rewritten kinds allowed inside an opaque chart-sheet graph.
pub const CHART_SHEET_RELATIONSHIPS: &[&str] = &["chartsheet", "drawing", "chart", "chartex", "chartstyle", "chartcolorstyle", "chartusershapes"];

/// A relationship from an owning part (the package root, the workbook or a sheet, or a kept part)
/// to a kept part or to an external target.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedRel {
    /// The id in the source file (`rId7`). Ids of an owner GridCraft writes are reassigned on save.
    pub id: String,
    /// The full relationship type URI.
    pub rel_type: String,
    /// The original part name of the target (no leading `/`), or the raw target of an external
    /// relationship. External targets are never opened.
    pub target: String,
    pub external: bool,
}

/// A kept package part.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreservedPart {
    /// Part name in the source file (no leading `/`).
    pub name: String,
    pub content_type: String,
    pub data: Arc<[u8]>,
    /// The part's own relationships, ids unchanged (the part's bytes refer to them).
    pub rels: Vec<PreservedRel>,
    /// Differential formats its XML refers to by `dxfId`, by their id in the source file's styles
    /// part. GridCraft rewrites the styles part, so the ids are renumbered on save (kept
    /// PivotTables).
    pub dxfs: Vec<(u32, Style)>,
    /// Custom number formats its XML refers to by `numFmtId` (code by id in the source file),
    /// renumbered on save like [`Self::dxfs`] (kept PivotTables and pivot caches).
    pub num_fmts: Vec<(u32, String)>,
}

/// A raw XML element of an owning part that refers to kept parts, re-emitted on save with its
/// relationship ids rewritten, or that Excel needs back unchanged (the workbook's `fileVersion`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreservedXml {
    /// Which slot of the owner it belongs in (`externalReferences`, `fileVersion`, `ext`,
    /// `oleObjects`, `controls`, `group`, `slicer`).
    pub slot: String,
    /// The element, namespace declarations it needs included.
    pub xml: String,
}

/// Formatted text for an unchanged legacy XLSX note without replies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedNoteText {
    pub author: String,
    /// The plain text GridCraft displayed on import.
    pub text: String,
    /// The XLSX string codec's `<text>` element with phonetic children removed.
    pub xml: String,
}

/// A chart sheet (a sheet that holds one chart and no cells) kept as it was in the source file. Its
/// part, drawing, chart, style and colour parts are in [`Preserved::parts`]; the workbook
/// relationship to it is in [`Preserved::rels`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedSheet {
    pub name: String,
    pub visibility: Visibility,
    /// The id of the workbook relationship to the chart sheet part, in the source file.
    pub rel_id: String,
    /// How many worksheets come before it: its position among the model's sheets.
    pub before: usize,
    /// Its `sheetId` in the source file.
    pub sheet_id: u32,
}

/// An embedded chart (a chart in a sheet's drawing) kept as it was in the source file, so that
/// what the model doesn't hold (fonts, point colours, axis bounds, line dashes…) survives a save.
/// It is written in place of GridCraft's own chart part only while the model's chart still equals
/// [`Self::chart`], apart from its id and position.
#[derive(Clone, Debug, PartialEq)]
pub struct PreservedChart {
    /// The id of the model chart read from it.
    pub id: u32,
    /// The chart as GridCraft read it from the kept part (id 0, default anchor).
    pub chart: Chart,
    /// Part name of the chart part in the source file (no leading `/`).
    pub part: String,
    /// The chart part and every part its relationships reach (style, colours, user shapes…).
    pub parts: Vec<PreservedPart>,
}

/// A shape or picture as its file had it, so that what the model doesn't hold (its figure when it
/// is not a [`crate::ShapeKind`], gradients, shadows, text in several formats, links, the crop of a
/// picture…) survives a save: what the user changes is changed in it.
#[derive(Clone, Debug)]
pub struct PreservedObject {
    /// The object's element, with the prefixes the file-format crate reads with.
    pub xml: String,
    /// The anchor's `xdr:clientData`, the same.
    pub client_data: Option<String>,
    /// Its relationships: links, as anything else the model holds or can't be kept.
    pub links: Vec<PreservedRel>,
    /// Its size as read, in pixels.
    pub size: (f32, f32),
    pub read: ReadObject,
}

/// What the model got from a [`PreservedObject`].
#[derive(Clone, Debug)]
pub enum ReadObject {
    Shape(Box<Shape>),
    Picture { data: Arc<Vec<u8>>, alt: String },
}

/// The [`PreservedObject`] a shape or picture was read from, which goes with its copies. Not a
/// part of what it is: two that differ only in this are equal. Not in JSON.
#[derive(Clone, Debug, Default)]
pub struct ObjectSource(pub Option<Arc<PreservedObject>>);

impl PartialEq for ObjectSource {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// An object of the sheet's drawing that is kept as it was (an element of [`Preserved::drawing`]):
/// where it is, which follows the cells as that of any other object, and what painters show for it.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptObject {
    /// Its place in the drawing's `elements`.
    pub element: usize,
    pub anchor: Anchor,
    /// The anchor as read: the element has it.
    pub read: Anchor,
    /// The objects of a group, in the order to paint them. Empty for what isn't shown.
    pub parts: Vec<GroupPart>,
    /// It is a control or an embedded object, kept with the sheet and not in its drawing
    /// (`element` says nothing then): it is painted over the other objects.
    pub over: bool,
    /// Whether it goes on paper.
    pub print: bool,
    /// The form control it is: its parts change with the cells it shows.
    pub control: Option<Box<KeptControl>>,
    /// The slicer or timeline it is: its parts change with the cells it filters.
    pub slicer: Option<Box<KeptSlicer>>,
}

/// What a slicer or a timeline that is only shown shows.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptSlicer {
    /// `None` when its header is hidden.
    pub caption: Option<String>,
    pub columns: u32,
    /// The height of its buttons, in pixels.
    pub row: f32,
    /// The items scrolled out above.
    pub start: u32,
    pub items: KeptSlicerItems,
    pub look: SlicerLook,
}

#[derive(Clone, Debug, PartialEq)]
pub enum KeptSlicerItems {
    /// The items of a PivotTable's field, as the file has them.
    Listed(Vec<KeptSlicerItem>),
    /// The values in a column of a table ([`SlicerTarget::Table`]), which the cells say.
    Column { target: SlicerTarget, descending: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeptSlicerItem {
    pub value: gridcraft_core::Value,
    /// The number is a date.
    pub date: bool,
    pub chosen: bool,
    /// Something is left of it with the other filters.
    pub data: bool,
}

/// The colours of a slicer, from its style.
#[derive(Clone, Debug, PartialEq)]
pub struct SlicerLook {
    pub whole: SlicerFace,
    /// Its `line` goes under the caption.
    pub header: SlicerFace,
    /// The size of the letters in points: of the caption and of the items.
    pub sizes: [f32; 2],
    /// Chosen with data, chosen without it, not chosen with data, not chosen without it.
    pub items: [SlicerFace; 4],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlicerFace {
    pub fill: Option<crate::Color>,
    pub line: Option<crate::Color>,
    pub ink: crate::Color,
    pub bold: bool,
}

/// The form controls that are only shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptControlKind {
    CheckBox,
    Radio,
    DropDown,
    List,
    GroupBox,
    Label,
    Edit,
}

/// What a form control that is only shown shows.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptControl {
    pub kind: KeptControlKind,
    pub text: String,
    pub font: Option<String>,
    /// The size of its text in points.
    pub size: f32,
    pub color: Option<crate::Color>,
    pub align: crate::ShapeTextAlign,
    /// The cell with its state, as reference text.
    pub link: Option<String>,
    /// The cells with the entries of a list, as reference text.
    pub items: Option<String>,
    /// The state in the file: 0, 1 or 2 (mixed) for a check box or a radio button, and the number
    /// of the entry selected, from 1, for a list.
    pub state: u32,
    /// The entries of a list scrolled out above.
    pub top: u32,
    /// The first radio button of its group.
    pub first: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GroupPart {
    Shape(Box<Shape>),
    Image(Box<Image>),
    Chart(Box<Chart>),
}

impl GroupPart {
    pub fn anchor(&self) -> &Anchor {
        match self {
            GroupPart::Shape(o) => &o.anchor,
            GroupPart::Image(o) => &o.anchor,
            GroupPart::Chart(o) => &o.anchor,
        }
    }
    fn anchor_mut(&mut self) -> &mut Anchor {
        match self {
            GroupPart::Shape(o) => &mut o.anchor,
            GroupPart::Image(o) => &mut o.anchor,
            GroupPart::Chart(o) => &mut o.anchor,
        }
    }
}

impl KeptObject {
    /// The `element` of a control that no part of the file has: it is saved from its `control`.
    pub const NEW: usize = usize::MAX;

    /// The parts with their anchors where the group is now.
    pub fn placed(&self) -> impl Iterator<Item = Cow<'_, GroupPart>> {
        let (from, to) = (self.read, self.anchor);
        let scale = |new: f32, old: f32| if old > 0.0 { new / old } else { 1.0 };
        let (sx, sy) = (scale(to.width, from.width), scale(to.height, from.height));
        self.parts.iter().map(move |part| {
            if from == to {
                return Cow::Borrowed(part);
            }
            // A part's anchor has the group's cell.
            let mut part = part.clone();
            let a = part.anchor_mut();
            *a = Anchor { dx: to.dx + (a.dx - from.dx) * sx, dy: to.dy + (a.dy - from.dy) * sy, width: a.width * sx, height: a.height * sy, ..to };
            Cow::Owned(part)
        })
    }
}

/// A PivotTable the model holds, with its definition part as it was in the source file. What the
/// model doesn't hold (item order, formats, grouping, the layout of the last refresh…) survives a
/// save: the part and its cache are written back while the model's PivotTable still equals
/// [`Self::table`], apart from its position and source, which are updated in them.
#[derive(Clone, Debug, PartialEq)]
pub struct PreservedPivot {
    /// The PivotTable as GridCraft read it.
    pub table: PivotTable,
    /// Its definition part.
    pub part: PreservedPart,
    /// Part name of its cache definition, kept with the workbook (no leading `/`).
    pub cache: String,
    /// A digest of the source's values when the file was read; `None` when the source can't be
    /// found or is too large. The cache is stale once they change.
    pub source: Option<u64>,
}

/// The cache of a slicer or a timeline as it was in the source file. It is written back while
/// what it filters is still in the workbook.
#[derive(Clone, Debug, PartialEq)]
pub struct PreservedSlicerCache {
    /// Its name, which the slicers that show it refer to.
    pub name: String,
    pub part: PreservedPart,
    pub filters: SlicerTarget,
}

/// What a slicer or a timeline filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlicerTarget {
    /// PivotTables, by the `sheetId` of their sheet in the file and their name.
    Pivots(Vec<(u32, String)>),
    /// A column of a table, by the table's id in the model. The column is found by its name, or
    /// by its place when the table still has as many columns.
    Table { table: u32, column: String, index: usize, columns: usize },
}

/// The XLSX custom table styles and the original formatting they refer to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PreservedTableStyles {
    pub default_table: Option<String>,
    pub default_pivot: Option<String>,
    pub styles: Vec<PreservedTableStyle>,
    /// XML for each referenced differential format, with its resolved number format if stated.
    /// A locale-dependent built-in number format without a code has none: its XML is written as is.
    pub dxfs: Vec<(String, Option<crate::NumFmt>)>,
    /// Prefixed namespace declarations inherited from the source style sheet and DXF list.
    pub dxf_namespaces: Vec<(String, String)>,
    pub indexed_colors: Vec<u32>,
    /// The style sheet's extensions with the formats of slicer and timeline styles, whose names
    /// are among `styles`.
    pub extensions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreservedTableStyle {
    pub name: String,
    pub table: Option<bool>,
    pub pivot: Option<bool>,
    pub elements: Vec<PreservedTableStyleElement>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreservedTableStyleElement {
    pub kind: String,
    pub size: Option<u32>,
    /// Index into the kept differential formats, when the element has formatting.
    pub dxf: Option<usize>,
}

/// Unmodelled content kept for one owner (the workbook, which also holds package-root content,
/// or one sheet).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preserved {
    /// Relationships of the package root (`_rels/.rels`) to kept parts (workbook owner only).
    pub package_rels: Vec<PreservedRel>,
    /// Relationships of the owning workbook or sheet part to kept parts.
    pub rels: Vec<PreservedRel>,
    /// Every kept part reachable from `package_rels` and `rels`.
    pub parts: Vec<PreservedPart>,
    /// Owner XML elements that refer to kept parts.
    pub elements: Vec<PreservedXml>,
    /// The sheet's legacy VML drawing when kept elements need its shapes (form controls, OLE
    /// objects). Its own relationships point into `parts`.
    pub vml: Option<PreservedPart>,
    /// Chart sheets, in file order (workbook owner only).
    pub sheets: Vec<PreservedSheet>,
    /// The original parts of the sheet's embedded charts (sheet owner only).
    pub charts: Vec<PreservedChart>,
    /// The original parts of the sheet's PivotTables (sheet owner only).
    pub pivots: Vec<PreservedPivot>,
    /// The caches of the workbook's slicers and timelines (workbook owner only).
    pub slicer_caches: Vec<PreservedSlicerCache>,
    /// The parts that list the slicers and timelines on the sheet (sheet owner only). Their
    /// anchors are in [`Self::drawing`].
    pub slicers: Vec<PreservedPart>,
    /// Content of the sheet's drawing part that is written back as it was: the anchors of grouped
    /// shapes, slicers and timelines in `elements`, with the drawing's `rels` they use and the `parts` behind those
    /// (sheet owner only).
    pub drawing: Option<Box<Preserved>>,
    /// A native JSON file held chart sheets that could not be read, so none were kept. Set only
    /// by the JSON reader, for the open to report; never written.
    pub chart_sheets_unreadable: bool,
}

impl Preserved {
    pub fn is_empty(&self) -> bool {
        self.package_rels.is_empty()
            && self.rels.is_empty()
            && self.parts.is_empty()
            && self.elements.is_empty()
            && self.vml.is_none()
            && self.sheets.is_empty()
            && self.charts.is_empty()
            && self.pivots.is_empty()
            && self.slicer_caches.is_empty()
            && self.slicers.is_empty()
            && self.drawing.is_none()
    }
    /// Total bytes held.
    pub fn byte_len(&self) -> usize {
        self.parts
            .iter()
            .chain(self.vml.iter())
            .chain(self.charts.iter().flat_map(|c| c.parts.iter()))
            .chain(self.pivots.iter().map(|p| &p.part))
            .chain(self.slicer_caches.iter().map(|c| &c.part))
            .chain(self.slicers.iter())
            .fold(self.drawing.as_ref().map_or(0, |d| d.byte_len()), |n, p| n.saturating_add(p.data.len()))
    }
}

impl Preserved {
    /// The same content with the references of its charts rewritten: `rewrite` for the formulas of
    /// the chart parts, `rewrite_chart` for each embedded chart as it was read that `changes`.
    /// `None` when nothing changes. An embedded chart with a part that can't follow the edit loses
    /// its parts, so a save writes it from the model. Chart sheets and the charts of groups
    /// have no other source: theirs keep their parts.
    pub(crate) fn rewrite_charts(
        &self,
        changes: &dyn Fn(&Chart) -> bool,
        rewrite_chart: &dyn Fn(&mut Chart),
        rewrite: &dyn Fn(&mut String) -> bool,
    ) -> Option<Preserved> {
        // `None` for a part that can't be read.
        let parts = |list: &[PreservedPart]| -> Vec<(usize, Option<RewrittenPart>)> {
            let charts = list.iter().enumerate().filter(|(_, p)| p.content_type.contains("chart"));
            charts.map(|(i, p)| (i, rewrite_formulas(&p.data, rewrite))).collect()
        };
        let same = |parts: &[(usize, Option<RewrittenPart>)]| parts.iter().all(|(_, p)| p.as_ref().is_none_or(|p| p.data.is_none() && p.whole));
        let set = |list: &mut [PreservedPart], new: Vec<(usize, Option<RewrittenPart>)>| {
            for (i, part) in new {
                if let (Some(p), Some(data)) = (list.get_mut(i), part.and_then(|p| p.data)) {
                    p.data = data;
                }
            }
        };
        let own = parts(&self.parts);
        let charts: Vec<_> = self.charts.iter().map(|c| (changes(&c.chart), parts(&c.parts))).collect();
        let drawing = self.drawing.as_ref().and_then(|d| d.rewrite_charts(changes, rewrite_chart, rewrite));
        if same(&own) && drawing.is_none() && charts.iter().all(|(chart, parts)| !chart && same(parts)) {
            return None;
        }
        let mut out = self.clone();
        set(&mut out.parts, own);
        for (c, (chart, parts)) in out.charts.iter_mut().zip(charts) {
            let mut moved = false;
            if chart {
                let read = c.chart.clone();
                rewrite_chart(&mut c.chart);
                moved = c.chart != read;
            }
            if parts.iter().any(|(_, p)| p.as_ref().map_or(moved, |p| !p.whole)) {
                c.parts.clear();
            } else {
                set(&mut c.parts, parts);
            }
        }
        if let Some(d) = drawing {
            out.drawing = Some(Box::new(d));
        }
        Some(out)
    }
}

/// Relationship kinds of what can't be on two sheets: it has a name in the workbook, or it is a
/// table's, which a copy has as its own.
const NOT_COPIED: &[&str] = &["querytable", "tablesinglecells"];

impl Preserved {
    /// What a copy of the sheet keeps: its groups, controls, embedded objects, header pictures and
    /// the originals of its charts, whose references are rewritten as in [`Self::rewrite_charts`].
    /// PivotTables are copied with their cache, which is of the workbook. Slicers stay with the sheet.
    pub fn for_copy(&self, rewrite_chart: &dyn Fn(&mut Chart), rewrite: &dyn Fn(&mut String) -> bool) -> Option<Preserved> {
        let mut out = self.rewrite_charts(&|_| true, rewrite_chart, rewrite).unwrap_or_else(|| self.clone());
        out.slicers.clear();
        let shared = |r: &PreservedRel| r.rel_type.rsplit('/').next().is_some_and(|k| NOT_COPIED.contains(&k.to_ascii_lowercase().as_str()));
        if out.rels.iter().any(shared) {
            out.rels.retain(|r| !shared(r));
            // The parts that nothing else leads to.
            let name = |n: &str| n.trim_start_matches('/').to_ascii_lowercase();
            let mut reached = std::collections::HashSet::new();
            let mut next: Vec<String> =
                out.rels.iter().chain(out.vml.iter().flat_map(|v| &v.rels)).filter(|r| !r.external).map(|r| name(&r.target)).collect();
            while let Some(part) = next.pop() {
                if reached.insert(part.clone()) {
                    let of = out.parts.iter().filter(|p| name(&p.name) == part);
                    next.extend(of.flat_map(|p| &p.rels).filter(|r| !r.external).map(|r| name(&r.target)));
                }
            }
            out.parts.retain(|p| reached.contains(&name(&p.name)));
        }
        (!out.is_empty()).then_some(out)
    }
}

/// A chart part after an edit that moves references.
struct RewrittenPart {
    /// Its bytes, when they change.
    data: Option<Arc<[u8]>>,
    /// Every changed formula has a place and is spelled alike in files.
    whole: bool,
}

/// A chart part with `rewrite` applied to the text of its formulas (`c:f`, and `c15:f` and
/// `c15:sqref` in its extensions), the rest byte for byte. `None` when the part isn't UTF-8 or well formed.
fn rewrite_formulas(data: &[u8], rewrite: &dyn Fn(&mut String) -> bool) -> Option<RewrittenPart> {
    let xml = std::str::from_utf8(data).ok()?;
    let (mut out, mut done, mut at, mut whole) = (String::new(), 0, 0, true);
    while let Some((piece, rest)) = next_markup(xml.get(at..)?) {
        at = xml.len() - rest.len();
        let Markup::Tag(tag) = piece else { continue };
        let name = tag.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or_default();
        if tag.starts_with('/') || tag.ends_with('/') || !matches!(name.rsplit(':').next(), Some("f" | "sqref")) {
            continue;
        }
        let start = at;
        let (mut formula, mut end) = (String::new(), start);
        loop {
            let text = xml.get(end..)?;
            formula.push_str(&unescape(text.get(..text.find('<')?)?));
            let (piece, rest) = next_markup(text)?;
            if let Markup::Tag(_) = piece {
                end += text.find('<')?;
                break;
            }
            if let Markup::CData(text) = piece {
                formula.push_str(text);
            }
            end = xml.len() - rest.len();
        }
        if rewrite(&mut formula) {
            let alike = spelled_alike_in_files(&formula);
            whole &= alike;
            // Files have no `#`.
            if let Some(cell) = formula.strip_suffix('#').filter(|cell| spelled_alike_in_files(cell)) {
                formula = format!("_xlfn.ANCHORARRAY({cell})");
            }
            out.push_str(xml.get(done..start)?);
            out.push_str(&formula.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
            done = end;
        }
        at = end;
    }
    let data = (done > 0).then(|| (out + xml.get(done..).unwrap_or_default()).into_bytes().into());
    Some(RewrittenPart { data, whole })
}

/// What a `<` opens: a tag (what stands between its angle brackets), a CDATA section (its text),
/// or a comment, instruction or declaration.
enum Markup<'a> {
    Tag(&'a str),
    CData(&'a str),
    Other,
}

/// The first piece of markup of `xml` and what follows it.
fn next_markup(xml: &str) -> Option<(Markup<'_>, &str)> {
    let rest = xml.split_once('<')?.1;
    if let Some(text) = rest.strip_prefix("![CDATA[") {
        return text.split_once("]]>").map(|(text, rest)| (Markup::CData(text), rest));
    }
    if let Some(text) = rest.strip_prefix("!--") {
        return text.split_once("-->").map(|(_, rest)| (Markup::Other, rest));
    }
    let (tag, after) = rest.split_once('>')?;
    Some((if tag.starts_with(['!', '?']) { Markup::Other } else { Markup::Tag(tag) }, after))
}

/// XML text with its predefined and numeric references read; any other is left as written.
fn unescape(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let read = after.split_once(';').and_then(|(name, after)| {
            let c = match name {
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "amp" => '&',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = number.strip_prefix('x').map_or_else(|| number.parse().ok(), |hex| u32::from_str_radix(hex, 16).ok())?;
                    char::from_u32(code)?
                }
            };
            Some((c, after))
        });
        rest = match read {
            Some((c, after)) => {
                out.push(c);
                after
            }
            None => {
                out.push('&');
                after
            }
        };
    }
    out + rest
}

/// Whether a formula printed for the model reads the same in a file: only references, names and
/// unions. Files spell spills, `@`, `[@Column]`, trim references and newer functions their own way,
/// and a chart keeps no original with an error in it.
fn spelled_alike_in_files(formula: &str) -> bool {
    let (mut quote, mut before) = (None, ' ');
    for c in formula.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                let call = c == '(' && (before.is_alphanumeric() || matches!(before, '_' | '.'));
                if call || matches!(c, '#' | '@') || matches!((before, c), (':', '.') | ('.', ':')) {
                    return false;
                }
                if matches!(c, '\'' | '"') {
                    quote = Some(c);
                }
            }
        }
        before = c;
    }
    true
}

/// A kept part the reader could not keep: its package name, its unpacked size and why it was
/// dropped.
///
/// GridCraft keeps unmodelled content so that a save never loses it. A part above the per-part
/// limit, or one that no longer fits the keep budget (the kept bytes or the part slots another
/// kept part already used), can't be kept, and unlike a part it can rebuild, it can't be put back
/// either, so the writer refuses to save a workbook holding one of these instead of silently
/// losing the part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedPart {
    /// The package part name (`xl/model/item.data`).
    pub name: String,
    /// Its unpacked size in bytes, `None` when the package has no size for it (a missing part).
    pub size: Option<u64>,
    /// Why the keep failed: the limit or the budget it exhausted.
    pub reason: String,
}
