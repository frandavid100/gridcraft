//! Pictures, shapes and charts. One inside a cell is placed from that cell's corner, one of
//! `table:shapes` from the sheet's. The shapes of a group are read one by one.

use std::collections::HashMap;

use craft_odf::units::length_pt;
use craft_xml::El;
use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS};
use gridcraft_model::{
    Anchor, AnchorMode, FormControl, Image, LineIndex, NoteBox, NoteCorner, Preserved, PreservedChart, PreservedPart, PreservedRel, Shape, Workbook,
};

use super::content::{Drawing, part};
use super::control::{self, Control};
use super::figure::{self, Frame};
use super::style::Styles;
use super::{chart, package_error, view};
use crate::chart::ChartReadBudget;
use crate::drawing::{Keeper, Looks, shape_of};
use crate::xls_shapes::{Area, user_shapes};
use crate::{IoError, LeftOut, ReadReport};

const GRAPHIC: &str = "style:graphic-properties";
const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PX_PER_PT: f64 = 96.0 / 72.0;
/// The longest address of a link.
const MAX_LINK: usize = 8192;
/// Groups inside groups.
const MAX_DEPTH: usize = 32;

/// The box of a drawing on the sheet, in pixels, and how far it is turned with the clock, in degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    turn: f64,
}

/// Reads the drawings of the sheets, by sheet.
pub(super) struct Reader<'a, 'p> {
    pub package: &'a mut craft_odf::Package<'p>,
    pub styles: &'a Styles,
    /// The names the sheets got, by the file's.
    pub sheets: &'a HashMap<String, String>,
    pub report: &'a mut ReadReport,
    pictures: HashMap<String, std::sync::Arc<Vec<u8>>>,
    budget: ChartReadBudget,
    next_id: u32,
    charts: u32,
}

/// The sheet a drawing goes to: where its columns and rows are.
struct Grid {
    si: usize,
    cols: LineIndex,
    rows: LineIndex,
}

/// What a drawing's children take from it.
#[derive(Clone, Copy)]
struct Origin {
    x: f64,
    y: f64,
    mode: AnchorMode,
}

impl<'a, 'p> Reader<'a, 'p> {
    pub fn new(
        package: &'a mut craft_odf::Package<'p>,
        styles: &'a Styles,
        sheets: &'a HashMap<String, String>,
        report: &'a mut ReadReport,
    ) -> Reader<'a, 'p> {
        Reader { package, styles, sheets, report, pictures: HashMap::new(), budget: ChartReadBudget::new(), next_id: 1, charts: 0 }
    }

    /// Adds the drawings of sheet `si`, from the lowest to the topmost.
    pub fn sheet(&mut self, wb: &mut Workbook, si: usize, mut drawings: Vec<Drawing>, forms: &[El]) -> Result<(), IoError> {
        let Some(sheet) = wb.sheet(si).filter(|_| !drawings.is_empty()) else { return Ok(()) };
        let grid = Grid {
            si,
            cols: LineIndex::new(&sheet.cols, sheet.default_col_width, MAX_COLS),
            rows: LineIndex::new(&sheet.rows, sheet.default_row_height, MAX_ROWS),
        };
        drawings.sort_by_key(|d| d.el.attr("draw:z-index").and_then(|z| z.parse::<i64>().ok()).unwrap_or(0));
        for d in drawings {
            if d.el.name == "office:annotation" {
                note(wb, &grid, &d);
                continue;
            }
            if d.el.name == "draw:control" {
                self.control(wb, &grid, &d, forms);
                continue;
            }
            let mode = match d.cell {
                None => AnchorMode::Absolute,
                Some(_) if d.el.attr("table:end-cell-address").is_some() => AnchorMode::MoveAndSize,
                Some(_) => AnchorMode::MoveOnly,
            };
            let (x, y) = d.cell.map_or((0.0, 0.0), |c| (grid.cols.start(c.col), grid.rows.start(c.row)));
            self.drawing(wb, &grid, &d.el, Origin { x, y, mode }, None, MAX_DEPTH)?;
        }
        Ok(())
    }

    fn drawing(&mut self, wb: &mut Workbook, grid: &Grid, e: &El, at: Origin, link: Option<&PreservedRel>, depth: usize) -> Result<(), IoError> {
        match e.name.as_str() {
            "draw:g" | "draw:a" if depth > 0 => {
                let own = e.attr("xlink:href").filter(|h| h.len() <= MAX_LINK && e.name == "draw:a");
                let own = own.and_then(|h| view::target(h, self.sheets)).map(|(target, external)| figure::link(&target, external));
                let link = own.as_ref().or(link);
                for e in e.elements() {
                    self.drawing(wb, grid, e, at, link, depth - 1)?;
                }
            }
            "draw:control" => self.report.leave(LeftOut::Controls, 1),
            "draw:frame" => self.frame(wb, grid, e, at, link)?,
            n if n.starts_with("draw:") || n.starts_with("dr3d:") => match self.shape(e, at, grid, link) {
                Some(s) => self.push_shape(wb, grid, s),
                None => self.report.leave(LeftOut::Shapes, u32::from(!figure::is_blank(e))),
            },
            _ => {}
        }
        Ok(())
    }

    fn control(&mut self, wb: &mut Workbook, grid: &Grid, d: &Drawing, forms: &[El]) {
        let at = d.cell.map_or((0.0, 0.0), |c| (grid.cols.start(c.col), grid.rows.start(c.row)));
        let mode = if d.cell.is_some() { AnchorMode::MoveOnly } else { AnchorMode::Absolute };
        let anchor = grid.anchor(place(&d.el, Origin { x: at.0, y: at.1, mode }), mode);
        let control = control::read(&d.el, forms, anchor, wb, self.sheets, self.styles);
        let id = self.id();
        match (control, wb.sheet_mut(grid.si)) {
            (Some(Control::Whole(c)), Some(sheet)) => sheet.controls.push(FormControl { id, ..c }),
            (Some(Control::Shown(o)), Some(sheet)) => sheet.kept_objects.push(o),
            _ => self.report.leave(LeftOut::Controls, 1),
        }
    }

    fn id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = id.saturating_add(1);
        id
    }

    fn push_shape(&mut self, wb: &mut Workbook, grid: &Grid, s: Shape) {
        let id = self.id();
        if let Some(sheet) = wb.sheet_mut(grid.si) {
            sheet.shapes.push(Shape { id, ..s });
        }
    }

    fn frame(&mut self, wb: &mut Workbook, grid: &Grid, e: &El, at: Origin, link: Option<&PreservedRel>) -> Result<(), IoError> {
        if let Some(object) = e.child("draw:object") {
            if self.chart(wb, grid, e, object, at)? {
                return Ok(());
            }
            let plotted = object.attr("draw:notify-on-update-of-ranges").is_some();
            self.report.leave(if plotted { LeftOut::Charts } else { LeftOut::Objects }, 1);
            return Ok(());
        }
        if ["draw:object-ole", "draw:plugin", "draw:applet", "draw:floating-frame"].iter().any(|n| e.child(*n).is_some()) {
            self.report.leave(LeftOut::Objects, 1);
            return Ok(());
        }
        if e.child("draw:image").is_none() {
            match self.shape(e, at, grid, link) {
                Some(s) => self.push_shape(wb, grid, s),
                None => self.report.leave(LeftOut::Shapes, 1),
            }
            return Ok(());
        }
        // A picture may come with others for programs that can't show it: a drawing with its pixels.
        let mime = |i: &El| match i.attr("draw:mime-type").or_else(|| i.attr("loext:mime-type")).filter(|m| !m.is_empty()) {
            Some("image/x-svm" | "application/x-openoffice-gdimetafile;windows_formatname=\"GDIMetaFile\"") => "application/octet-stream".to_string(),
            Some(m) => m.to_string(),
            None => crate::drawing::mime_for(i.attr("xlink:href").unwrap_or("")).to_string(),
        };
        let mut pictures: Vec<(&El, String)> = e.children("draw:image").map(|i| (i, mime(i))).collect();
        pictures.sort_by_key(|(_, m)| !matches!(m.as_str(), "image/png" | "image/jpeg" | "image/gif"));
        for (i, mime) in pictures {
            let Some(data) = i.attr("xlink:href").map(|h| self.picture(h)).transpose()?.flatten() else { continue };
            let text = |n: &str| e.child(n).map(|t| t.text().into_owned()).filter(|t| !t.is_empty());
            let alt = text("svg:desc").or_else(|| text("svg:title")).unwrap_or_default();
            let (place, _) = placed(e, at);
            let anchor = grid.anchor(place.as_turned(), at.mode);
            let mut image = Image { id: self.id(), anchor, data, mime, alt, source: Default::default() };
            let p = self.styles.graphic(e.attr("draw:style-name"));
            let mirror = p.get(GRAPHIC, "style:mirror").unwrap_or("none");
            let looks = Looks {
                crop: figure::crop(&p, &image.data),
                turns: figure::turns(place.turn, (mirror.contains("horizontal"), mirror.contains("vertical"))),
                tones: figure::tones(&p),
                line: figure::line(&p, self.styles, false),
                link,
            };
            if !looks.is_plain() {
                image.source = Keeper::framed(&image, &looks, (place.width, place.height));
            }
            if let Some(sheet) = wb.sheet_mut(grid.si) {
                sheet.images.push(image);
            }
            return Ok(());
        }
        self.report.leave(LeftOut::Images, 1);
        Ok(())
    }

    /// The bytes of a picture of the package. `None` for one that is elsewhere or missing.
    fn picture(&mut self, href: &str) -> Result<Option<std::sync::Arc<Vec<u8>>>, IoError> {
        let name = href.strip_prefix("./").unwrap_or(href);
        if let Some(data) = self.pictures.get(name) {
            return Ok(Some(data.clone()));
        }
        let Some(data) = self.package.read(name).map_err(package_error)? else { return Ok(None) };
        let data = std::sync::Arc::new(data);
        self.pictures.insert(name.to_string(), data.clone());
        Ok(Some(data))
    }

    /// Reads `object` when it is a chart.
    fn chart(&mut self, wb: &mut Workbook, grid: &Grid, frame: &El, object: &El, at: Origin) -> Result<bool, IoError> {
        let Some(href) = object.attr("xlink:href") else { return Ok(false) };
        let folder = href.strip_prefix("./").unwrap_or(href).trim_end_matches('/');
        let Some(xml) = self.package.read(&format!("{folder}/content.xml")).map_err(package_error)? else { return Ok(false) };
        // An object that can't be read is no reason to refuse the sheets.
        let Ok(root) = part(&xml) else { return Ok(false) };
        let common = self.package.read(&format!("{folder}/styles.xml")).map_err(package_error)?.and_then(|x| part(&x).ok());
        let Some((mut chart, xml)) = chart::read(&root, common.as_ref(), wb, grid.si, self.sheets, &mut self.budget) else { return Ok(false) };
        self.charts += 1;
        let mut rels = vec![];
        let mut xml = xml;
        let over = chart::element(&root).and_then(|c| self.over_chart(c, common.as_ref(), &root)).map(|data| {
            let name = format!("xl/drawings/chartShapes{}.xml", self.charts);
            rels.push(PreservedRel { id: "rId1".into(), rel_type: format!("{RELS}/chartUserShapes"), target: name.clone(), external: false });
            if let Some(end) = xml.rfind("</c:chartSpace>") {
                xml.insert_str(end, &format!("<c:userShapes xmlns:r=\"{RELS}\" r:id=\"rId1\"/>"));
            }
            PreservedPart {
                name,
                content_type: "application/vnd.openxmlformats-officedocument.drawingml.chartshapes+xml".into(),
                data: data.into_bytes().into(),
                ..PreservedPart::default()
            }
        });
        let part = format!("xl/charts/chart{}.xml", self.charts);
        let as_read = crate::passthrough::unplaced(&chart);
        chart.id = self.id();
        chart.anchor = grid.anchor(place(frame, at), at.mode);
        let kept = PreservedChart {
            id: chart.id,
            chart: as_read,
            part: part.clone(),
            parts: [PreservedPart {
                rels,
                name: part,
                content_type: crate::write::CT_CHART.into(),
                data: xml.into_bytes().into(),
                ..PreservedPart::default()
            }]
            .into_iter()
            .chain(over)
            .collect(),
        };
        if let Some(sheet) = wb.sheet_mut(grid.si) {
            sheet.charts.push(chart);
            let mut p: Preserved = sheet.preserved.take().map(std::sync::Arc::unwrap_or_clone).unwrap_or_default();
            p.charts.push(kept);
            sheet.preserved = Some(std::sync::Arc::new(p));
        }
        Ok(true)
    }

    /// The part with the shapes drawn over a chart.
    fn over_chart(&mut self, chart: &El, common: Option<&El>, root: &El) -> Option<String> {
        let shapes = chart::shapes(chart);
        let (width, height) = chart::size(chart);
        let size = (width * PX_PER_PT, height * PX_PER_PT);
        if shapes.is_empty() || size.0 <= 0.0 || size.1 <= 0.0 {
            self.report.leave(LeftOut::Shapes, shapes.len() as u32);
            return None;
        }
        let styles = Styles::of_chart(common, root);
        let mut drawn = vec![];
        for e in shapes {
            let (place, flips) = placed(e, Origin { x: 0.0, y: 0.0, mode: AnchorMode::Absolute });
            let frame = Frame { size: (place.width, place.height), turn: place.turn, flips, link: None };
            let box_ = place.as_turned();
            match figure::xml(e, &styles, &frame).filter(|_| e.child("draw:image").is_none()) {
                Some(xml) => drawn.push((xml, Area { x: box_.x, y: box_.y, w: box_.width, h: box_.height })),
                None => self.report.leave(LeftOut::Shapes, u32::from(!figure::is_blank(e))),
            }
        }
        (!drawn.is_empty()).then(|| user_shapes(&drawn, size))
    }

    /// A shape. `None` for a figure that can't be told.
    fn shape(&self, e: &El, at: Origin, grid: &Grid, link: Option<&PreservedRel>) -> Option<Shape> {
        let (place, flips) = placed(e, at);
        let frame = Frame { size: (place.width, place.height), turn: place.turn, flips, link: link.map(|l| l.id.as_str()) };
        let xml = figure::xml(e, self.styles, &frame)?;
        let object = shape_of(&xml, grid.anchor(place.as_turned(), at.mode))?;
        Some(Shape { source: Keeper::made(&xml, &object, link), ..object })
    }
}

/// The box of a drawing, and whether it is mirrored across and down.
fn placed(e: &El, at: Origin) -> (Place, (bool, bool)) {
    let own = place(e, at);
    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (px(e, "svg:x1"), px(e, "svg:y1"), px(e, "svg:x2"), px(e, "svg:y2")) {
        // A line goes from the top left corner of its box to the bottom right one.
        let corner = Place { x: at.x + x1.min(x2), y: at.y + y1.min(y2), width: (x2 - x1).abs(), height: (y2 - y1).abs(), turn: own.turn };
        return (corner, (x2 < x1, y2 < y1));
    }
    let mirrored = |name: &str| e.child("draw:enhanced-geometry").and_then(|g| g.attr(name)) == Some("true");
    (own, (mirrored("draw:mirror-horizontal"), mirrored("draw:mirror-vertical")))
}

impl Place {
    /// The box its anchor has: that of one nearer to lying on its side is the one it takes once
    /// turned, as in Excel.
    fn as_turned(self) -> Place {
        if !(45.0..135.0).contains(&self.turn.rem_euclid(180.0)) {
            return self;
        }
        let (x, y) = (self.x + (self.width - self.height) / 2.0, self.y + (self.height - self.width) / 2.0);
        Place { x, y, width: self.height, height: self.width, turn: self.turn }
    }
}

impl Grid {
    fn anchor(&self, p: Place, mode: AnchorMode) -> Anchor {
        let (x, y) = (p.x.clamp(0.0, 1e7), p.y.clamp(0.0, 1e7));
        let line = |index: &LineIndex, at: f64, max: u32| {
            // The last line that starts at or before the point.
            let (mut low, mut high) = (0u32, max - 1);
            while low < high {
                let mid = low + (high - low).div_ceil(2);
                if index.start(mid) <= at { low = mid } else { high = mid - 1 }
            }
            low
        };
        let (col, row) = (line(&self.cols, x, MAX_COLS), line(&self.rows, y, MAX_ROWS));
        let size = |v: f64| v.clamp(0.0, 1e7) as f32;
        Anchor {
            cell: CellRef::new(row, col),
            dx: (x - self.cols.start(col)).max(0.0) as f32,
            dy: (y - self.rows.start(row)).max(0.0) as f32,
            width: size(p.width),
            height: size(p.height),
            mode,
        }
    }
}

/// The size of a note's box and, when it is always shown, its place. LibreOffice puts the others
/// beside their cell.
fn note(wb: &mut Workbook, grid: &Grid, d: &Drawing) {
    let (Some(width), Some(height)) = (px(&d.el, "svg:width"), px(&d.el, "svg:height")) else { return };
    let Some((cell, note)) = d.cell.and_then(|c| Some((c, wb.sheet_mut(grid.si)?.comments.get_mut(&c)?))) else { return };
    let beside = (grid.cols.start((cell.col + 1).min(MAX_COLS - 1)) + 15.0, grid.rows.start(cell.row) + 2.0);
    let shown = note.visible.then(|| px(&d.el, "svg:x").zip(px(&d.el, "svg:y"))).flatten();
    let (x, y) = shown.unwrap_or(beside);
    let corner = |x: f64, y: f64| {
        let a = grid.anchor(Place { x, y, width: 0.0, height: 0.0, turn: 0.0 }, AnchorMode::Absolute);
        let from = |line: u32, cell: u32| i64::from(line) - i64::from(cell);
        NoteCorner { col: from(a.cell.col, cell.col), col_px: a.dx.round() as u32, row: from(a.cell.row, cell.row), row_px: a.dy.round() as u32 }
    };
    let (width, height) = (width.clamp(1.0, 1e5), height.clamp(1.0, 1e5));
    note.note_box = Some(NoteBox { from: corner(x, y), to: corner(x + width, y + height), size_pt: Some((width / PX_PER_PT, height / PX_PER_PT)) });
}

fn px(e: &El, name: &str) -> Option<f64> {
    e.attr(name).and_then(length_pt).map(|v| v * PX_PER_PT).filter(|v| v.is_finite())
}

/// Where a drawing stands: its corner and size, or its size and a transformation.
fn place(e: &El, at: Origin) -> Place {
    let get = |name: &str| px(e, name).unwrap_or(0.0);
    let (width, height) = (get("svg:width"), get("svg:height"));
    let own = Place { x: at.x + get("svg:x"), y: at.y + get("svg:y"), width, height, turn: 0.0 };
    let Some((angle, x, y)) = e.attr("draw:transform").and_then(transform) else { return own };
    // It is turned about its corner, against the clock, and then moved. Here it turns about its middle.
    let (sin, cos) = angle.sin_cos();
    let (hx, hy) = (width / 2.0, height / 2.0);
    let (cx, cy) = (hx * cos + hy * sin + x, hy * cos - hx * sin + y);
    Place { x: at.x + cx - hx, y: at.y + cy - hy, width, height, turn: -angle.to_degrees() }
}

/// The turn, in radians against the clock, and the move of `rotate (0.5) translate (1cm 2cm)`.
fn transform(t: &str) -> Option<(f64, f64, f64)> {
    let (mut angle, mut x, mut y) = (0.0, 0.0, 0.0);
    for f in t.split(')') {
        let Some((name, args)) = f.split_once('(') else { continue };
        let args: Vec<&str> = args.split([' ', ',']).filter(|a| !a.is_empty()).collect();
        let length = |i: usize| args.get(i).and_then(|a| length_pt(a)).map_or(0.0, |v| v * PX_PER_PT);
        match name.trim_matches([' ', ',']) {
            "rotate" => angle += args.first()?.parse::<f64>().ok()?,
            "translate" => (x, y) = (x + length(0), y + length(1)),
            _ => {}
        }
    }
    (angle.is_finite() && x.is_finite() && y.is_finite()).then_some((angle, x, y))
}
