//! Pictures, shapes and charts. One inside a cell is placed from that cell's corner, one of
//! `table:shapes` from the sheet's. The shapes of a group are read one by one.

use std::collections::HashMap;

use craft_odf::units::length_pt;
use craft_xml::El;
use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS};
use gridcraft_model::{
    Anchor, AnchorMode, Color, FormControl, Image, LineIndex, NoteBox, NoteCorner, Preserved, PreservedChart, PreservedPart, Shape, ShapeFormat,
    ShapeKind, ShapeTextAlign, ShapeTextAnchor, Workbook,
};

use super::content::{Drawing, part, plain_text};
use super::control::{self, Control};
use super::style::Styles;
use super::{chart, package_error};
use crate::chart::ChartReadBudget;
use crate::{IoError, LeftOut, ReadReport};

const GRAPHIC: &str = "style:graphic-properties";
const PX_PER_PT: f64 = 96.0 / 72.0;
const EMU_PER_PT: f64 = 12_700.0;
/// Groups inside groups.
const MAX_DEPTH: usize = 32;
/// The width of an outline that gives none, or zero: a hairline.
const HAIRLINE: f64 = 0.25;
/// The thickest line a block arrow is drawn as, in points.
const ARROW: f64 = 3.0;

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
            self.drawing(wb, &grid, &d.el, Origin { x, y, mode }, MAX_DEPTH)?;
        }
        Ok(())
    }

    fn drawing(&mut self, wb: &mut Workbook, grid: &Grid, e: &El, at: Origin, depth: usize) -> Result<(), IoError> {
        match e.name.as_str() {
            "draw:g" | "draw:a" if depth > 0 => {
                // The link of a picture has no place in the workbook.
                self.report.leave(LeftOut::Links, u32::from(e.name == "draw:a"));
                for e in e.elements() {
                    self.drawing(wb, grid, e, at, depth - 1)?;
                }
            }
            "draw:control" => self.report.leave(LeftOut::Controls, 1),
            "draw:frame" => self.frame(wb, grid, e, at)?,
            n if n.starts_with("draw:") || n.starts_with("dr3d:") => match self.shape(e, at, grid) {
                Some(s) => self.push_shape(wb, grid, s),
                None => self.report.leave(LeftOut::Shapes, 1),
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

    fn frame(&mut self, wb: &mut Workbook, grid: &Grid, e: &El, at: Origin) -> Result<(), IoError> {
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
            match self.shape(e, at, grid) {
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
            let anchor = grid.anchor(place(e, at), at.mode);
            let image = Image { id: self.id(), anchor, data, mime, alt, source: Default::default() };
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
        self.report.leave(LeftOut::Shapes, chart::element(&root).map_or(0, chart::shapes));
        self.charts += 1;
        let part = format!("xl/charts/chart{}.xml", self.charts);
        let as_read = crate::passthrough::unplaced(&chart);
        chart.id = self.id();
        chart.anchor = grid.anchor(place(frame, at), at.mode);
        let kept = PreservedChart {
            id: chart.id,
            chart: as_read,
            part: part.clone(),
            parts: vec![PreservedPart {
                name: part,
                content_type: crate::write::CT_CHART.into(),
                data: xml.into_bytes().into(),
                ..PreservedPart::default()
            }],
        };
        if let Some(sheet) = wb.sheet_mut(grid.si) {
            sheet.charts.push(chart);
            let mut p: Preserved = sheet.preserved.take().map(std::sync::Arc::unwrap_or_clone).unwrap_or_default();
            p.charts.push(kept);
            sheet.preserved = Some(std::sync::Arc::new(p));
        }
        Ok(true)
    }

    /// A shape as the nearest the workbook has. `None` for a figure that nothing it has looks like.
    fn shape(&self, e: &El, at: Origin, grid: &Grid) -> Option<Shape> {
        let style = e.attr("draw:style-name");
        let p = self.styles.graphic(style);
        let get = |name: &str| p.get(GRAPHIC, name);
        let color = |name: &str| get(name).and_then(craft_odf::units::rgb).map(Color::Rgb);
        // A text box of a frame holds its paragraphs.
        let body = e.child("draw:text-box").unwrap_or(e);
        let paragraphs = paragraphs(body);
        let lines: Vec<String> = paragraphs.iter().map(|p| plain_text(p)).collect();
        let text = if lines.iter().all(|l| l.trim().is_empty()) { String::new() } else { lines.join("\n") };
        let mut place = place(e, at);
        let geometry = e.child("draw:enhanced-geometry");
        let figure = geometry.and_then(|g| g.attr("draw:type")).unwrap_or("");
        let mut kind = match e.name.as_str() {
            "draw:line" | "draw:connector" => ShapeKind::Line,
            "draw:rect" if e.attr("draw:corner-radius").and_then(length_pt).is_some_and(|r| r > 0.0) => ShapeKind::RoundedRectangle,
            "draw:rect" => ShapeKind::Rectangle,
            "draw:ellipse" | "draw:circle" if e.attr("draw:kind").is_none_or(|k| k == "full") => ShapeKind::Ellipse,
            "draw:frame" | "draw:caption" => ShapeKind::TextBox,
            "draw:custom-shape" => figure_kind(figure, e.attr("draw:name").unwrap_or("")).or((!text.is_empty()).then_some(ShapeKind::Rectangle))?,
            _ if text.is_empty() => return None,
            _ => ShapeKind::Rectangle,
        };

        let mut format = ShapeFormat { no_fill: get("draw:fill") == Some("none"), no_line: get("draw:stroke") == Some("none"), ..Default::default() };
        let fill = self.styles.fill_color(&p).map(Color::Rgb);
        format.no_fill |= fill.is_none();
        let mut line = color("svg:stroke-color").unwrap_or_default();
        format.line_width_pt =
            Some(get("svg:stroke-width").and_then(length_pt).filter(|w| *w > 0.0).map_or(HAIRLINE, |w| (w * EMU_PER_PT).round() / EMU_PER_PT));

        if matches!(kind, ShapeKind::Line | ShapeKind::Arrow) {
            let block = block_arrow(figure);
            let (from, to) = match block {
                Some(turn) => {
                    // A block arrow is a line through its middle, of its own color.
                    line = fill.filter(|_| get("draw:fill") != Some("none")).unwrap_or(line);
                    format.no_line = false;
                    format.line_width_pt = Some((place.height.min(place.width) / PX_PER_PT / 3.0).clamp(HAIRLINE, ARROW));
                    let (cx, cy) = (place.x + place.width / 2.0, place.y + place.height / 2.0);
                    let (dx, dy) = if turn % 180 == 0 { (place.width / 2.0, 0.0) } else { (0.0, place.height / 2.0) };
                    let sign = if turn >= 180 { -1.0 } else { 1.0 };
                    ((cx - sign * dx, cy - sign * dy), (cx + sign * dx, cy + sign * dy))
                }
                None => ends(e, at, place, geometry),
            };
            let tip = |name: &str| {
                get(name).is_some_and(|m| !m.is_empty() && m != "none") && get(&format!("{name}-width")).and_then(length_pt) != Some(0.0)
            };
            let (start, end) = (tip("draw:marker-start"), tip("draw:marker-end") || block.is_some());
            kind = if start || end { ShapeKind::Arrow } else { ShapeKind::Line };
            place = if start && !end { line_place(to, from, place.turn) } else { line_place(from, to, place.turn) };
        }

        // An outline that is not drawn has no look.
        if format.no_line {
            (line, format.line_width_pt) = (Color::Auto, None);
        }

        // The font of the first paragraph that says something stands for all.
        let first = paragraphs.iter().find(|p| !p.deep_text().trim().is_empty());
        let run = first.and_then(|p| p.find_all("text:span").find(|s| !s.deep_text().trim().is_empty())).or(first.copied());
        let names = [e.attr("draw:text-style-name"), first.and_then(|p| p.attr("text:style-name"))];
        let (font, align, rtl) = self.styles.drawn_text(style, names, run.filter(|r| r.name == "text:span").and_then(|r| r.attr("text:style-name")));
        if !text.is_empty() {
            format.font_size = Some(font.size);
            format.bold = font.bold;
            format.italic = font.italic;
            format.text_color = (font.color != Color::Auto).then_some(font.color);
            format.font = Some(font.name).filter(|n| !n.is_empty());
            let centered = || get("draw:textarea-horizontal-align") == Some("center") && get("fo:wrap-option") == Some("no-wrap");
            format.align = Some(match align.as_deref() {
                Some("center") => ShapeTextAlign::Center,
                Some("end" | "right") => ShapeTextAlign::Right,
                _ if centered() => ShapeTextAlign::Center,
                _ => ShapeTextAlign::Left,
            });
            format.anchor = Some(match get("draw:textarea-vertical-align") {
                Some("middle") => ShapeTextAnchor::Middle,
                Some("bottom") => ShapeTextAnchor::Bottom,
                _ => ShapeTextAnchor::Top,
            });
            format.rtl = rtl;
        }
        Some(Shape {
            id: 0,
            kind,
            anchor: grid.anchor(place, at.mode),
            fill: fill.filter(|_| !format.no_fill).unwrap_or_default(),
            line,
            text,
            rotation: place.turn.rem_euclid(360.0) as f32,
            format,
            math: Default::default(),
            source: Default::default(),
        })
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

/// The ends of a line.
fn ends(e: &El, at: Origin, p: Place, geometry: Option<&El>) -> ((f64, f64), (f64, f64)) {
    if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (px(e, "svg:x1"), px(e, "svg:y1"), px(e, "svg:x2"), px(e, "svg:y2")) {
        return ((at.x + x1, at.y + y1), (at.x + x2, at.y + y2));
    }
    let mirrored = |name: &str| geometry.and_then(|g| g.attr(name)) == Some("true");
    let (mut a, mut b) = ((p.x, p.y), (p.x + p.width, p.y + p.height));
    if mirrored("draw:mirror-horizontal") {
        std::mem::swap(&mut a.0, &mut b.0);
    }
    if mirrored("draw:mirror-vertical") {
        std::mem::swap(&mut a.1, &mut b.1);
    }
    (a, b)
}

/// The place of a line from `a` to `b`. A line is drawn from the top left corner of its box to the
/// bottom right one, so one that runs another way is turned.
fn line_place(a: (f64, f64), b: (f64, f64), turn: f64) -> Place {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (width, height) = (dx.abs(), dy.abs());
    let own = (dy.atan2(dx) - height.atan2(width)).to_degrees();
    Place { x: a.0.min(b.0), y: a.1.min(b.1), width, height, turn: turn + own }
}

/// The paragraphs of a drawing's text, those of its lists included.
fn paragraphs(e: &El) -> Vec<&El> {
    e.elements()
        .flat_map(|c| match c.name.as_str() {
            "text:p" | "text:h" => vec![c],
            "text:list" | "text:list-item" | "text:list-header" | "text:section" => paragraphs(c),
            _ => vec![],
        })
        .collect()
}

/// Which way a block arrow points: to the right, down, to the left or up.
fn block_arrow(figure: &str) -> Option<u32> {
    Some(match figure {
        "ooxml-rightArrow" | "right-arrow" | "mso-spt13" => 0,
        "ooxml-downArrow" | "down-arrow" | "mso-spt67" => 90,
        "ooxml-leftArrow" | "left-arrow" | "mso-spt66" => 180,
        "ooxml-upArrow" | "up-arrow" | "mso-spt68" => 270,
        _ => return None,
    })
}

/// The shape a preset figure is, or is nearest to.
fn figure_kind(figure: &str, name: &str) -> Option<ShapeKind> {
    let plain = figure.strip_prefix("ooxml-").unwrap_or(figure);
    Some(match plain {
        "rect" | "rectangle" | "mso-spt1" | "mso-spt202" | "quadrat" => {
            let name = name.to_ascii_lowercase();
            if plain == "mso-spt202" || name.starts_with("textbox") || name.starts_with("text box") {
                ShapeKind::TextBox
            } else {
                ShapeKind::Rectangle
            }
        }
        "flowChartProcess" | "flowchart-process" => ShapeKind::Rectangle,
        "roundRect" | "round-rectangle" | "round-quadrat" | "mso-spt2" => ShapeKind::RoundedRectangle,
        "flowChartAlternateProcess" | "flowchart-alternate-process" | "flowChartTerminator" | "flowchart-terminator" => ShapeKind::RoundedRectangle,
        "ellipse" | "circle" | "mso-spt3" | "flowChartConnector" | "flowchart-connector" => ShapeKind::Ellipse,
        "triangle" | "isosceles-triangle" | "mso-spt5" | "flowChartExtract" | "flowchart-extract" => ShapeKind::Triangle,
        "line" | "mso-spt20" | "mso-spt32" => ShapeKind::Line,
        // A connector joins two points, whichever way it goes.
        _ if ["straightConnector", "bentConnector", "curvedConnector"].iter().any(|c| plain.starts_with(c)) => ShapeKind::Line,
        _ if block_arrow(figure).is_some() => ShapeKind::Arrow,
        _ if plain.starts_with("fontwork-") => ShapeKind::WordArt,
        _ => return None,
    })
}
