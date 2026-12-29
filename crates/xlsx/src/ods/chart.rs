//! Charts: a document of their own inside the spreadsheet's, `Object 1/content.xml`. Each is
//! written as the chart part an `.xlsx` file would have, which the workbook's chart is then read
//! from. The part is kept with it, so what the model has no place for (axis bounds, fonts, line
//! widths, error bars) is there when the workbook is saved.

use std::collections::HashMap;
use std::fmt::Write as _;

use craft_odf::style::Properties;
use craft_odf::units::{angle_deg, length_pt, percent, rgb};
use craft_xml::El;
use gridcraft_core::{DateSystem, RangeRef, Value, col_to_letters};
use gridcraft_model::{Chart, Workbook};

use super::content::plain_text;
use super::{address_list, area};
use crate::chart::{ChartReadBudget, cat_data, literal, num_data, ref_values, str_data};
use crate::xml::{esc, esc_attr, num};

const CHART: &str = "style:chart-properties";
const GRAPHIC: &str = "style:graphic-properties";
const TEXT: &str = "style:text-properties";
/// The name of the table a chart keeps its own copy of the data in.
const LOCAL: &str = "local-table";
const EMU_PER_PT: f64 = 12_700.0;
/// Points of a series given a format of their own.
const MAX_POINTS: u32 = 4096;
const MAX_SERIES: usize = 2000;

/// What a series refers to.
enum Source {
    /// A reference as a formula has it.
    Cells(String),
    /// The values themselves: those of the chart's own table.
    Values(Vec<Option<String>>),
}

/// The chart types a plot area is split into, one group each.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bar,
    Line,
    Area,
    Pie,
    Ring,
    Scatter,
    Bubble,
    Radar,
    FilledRadar,
    Stock,
}

impl Kind {
    /// The kind a series is drawn as. The chart's own decides unless its series can differ.
    fn of(chart: &str, series: &str) -> Kind {
        let class = match chart {
            "chart:circle" | "chart:ring" | "chart:radar" | "chart:filled-radar" | "chart:bubble" => chart,
            "chart:stock" if series != "chart:bar" => chart,
            _ if series.is_empty() => chart,
            _ => series,
        };
        match class {
            "chart:line" => Kind::Line,
            "chart:area" => Kind::Area,
            "chart:circle" => Kind::Pie,
            "chart:ring" => Kind::Ring,
            "chart:scatter" => Kind::Scatter,
            "chart:bubble" => Kind::Bubble,
            "chart:radar" => Kind::Radar,
            "chart:filled-radar" => Kind::FilledRadar,
            "chart:stock" => Kind::Stock,
            _ => Kind::Bar,
        }
    }

    /// Whether its series are lines and markers rather than filled shapes.
    fn lines(self) -> bool {
        matches!(self, Kind::Line | Kind::Scatter | Kind::Radar | Kind::Stock)
    }
}

struct Series<'a> {
    el: &'a El,
    kind: Kind,
    secondary: bool,
    style: Properties,
}

/// How the series of a plot area are laid over each other.
struct Plot {
    style: Properties,
    /// Bars that run across.
    across: bool,
    grouping: &'static str,
    /// Lines beside bars are not stacked with them.
    line_grouping: &'static str,
}

/// The table a chart keeps of its data.
#[derive(Default)]
struct LocalTable {
    rows: Vec<Vec<Option<String>>>,
    /// Where the copy of each range starts, by its address.
    copies: HashMap<String, (usize, usize)>,
}

impl LocalTable {
    fn read(chart: &El) -> LocalTable {
        const MAX_CELLS: usize = 1_000_000;
        let mut t = LocalTable::default();
        let mut left = MAX_CELLS;
        for table in chart.children("table:table") {
            let rows = table.elements().flat_map(|e| match e.name.as_str() {
                "table:table-header-rows" | "table:table-rows" => e.children("table:table-row").collect(),
                "table:table-row" => vec![e],
                _ => vec![],
            });
            for row in rows {
                let mut cells = vec![];
                for c in row.children("table:table-cell") {
                    if let Some(desc) = c.elements().find_map(|e| e.child("svg:desc")) {
                        t.copies.entry(desc.text().into_owned()).or_insert((t.rows.len(), cells.len()));
                    }
                    let value = match c.attr("office:value-type") {
                        Some("float" | "percentage" | "currency") => c.attr("office:value").filter(|v| *v != "NaN").map(str::to_string),
                        _ => c.child("text:p").map(plain_text).filter(|t| !t.is_empty()),
                    };
                    let repeat = c.attr("table:number-columns-repeated").and_then(|n| n.parse().ok()).unwrap_or(1usize).min(left);
                    left -= repeat;
                    cells.extend(std::iter::repeat_n(value, repeat));
                }
                t.rows.push(cells);
            }
        }
        t
    }

    fn cell(&self, row: usize, col: usize) -> Option<String> {
        self.rows.get(row)?.get(col)?.clone()
    }

    /// The values of `r`, as far as the table goes.
    fn range(&self, r: RangeRef) -> Vec<Option<String>> {
        let last_row = (r.end.row as usize).min(self.rows.len().saturating_sub(1));
        let width = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        let last_col = (r.end.col as usize).min(width.saturating_sub(1));
        (r.start.row as usize..=last_row).flat_map(|row| (r.start.col as usize..=last_col).map(move |col| self.cell(row, col))).collect()
    }

    /// The copy of the range at `address`, which runs across when the series do.
    fn copy(&self, address: &str, rows: bool, single: bool) -> Option<Vec<Option<String>>> {
        let (row, col) = *self.copies.get(address)?;
        Some(if single {
            vec![self.cell(row, col)]
        } else if rows {
            (col..self.rows.get(row)?.len()).map(|c| self.cell(row, c)).collect()
        } else {
            (row..self.rows.len()).map(|r| self.cell(r, col)).collect()
        })
    }
}

struct Writer<'a> {
    /// The width and height of the chart in points.
    size: (f64, f64),
    wb: &'a Workbook,
    si: usize,
    sheets: &'a HashMap<String, String>,
    styles: craft_odf::style::Styles,
    /// The gradients and dashes of the chart's own `styles.xml`, by name.
    named: HashMap<&'a str, &'a El>,
    local: LocalTable,
    by_rows: bool,
}

/// The chart of a chart document, with the part it was read from. `common` is its `styles.xml`, `si`
/// the sheet it stands on and `sheets` has the names the sheets got, by the file's. `None` when it plots nothing.
pub(super) fn read(
    root: &El,
    common: Option<&El>,
    wb: &Workbook,
    si: usize,
    sheets: &HashMap<String, String>,
    budget: &mut ChartReadBudget,
) -> Option<(Chart, String)> {
    let chart = element(root)?;
    let named = common.and_then(|c| c.child("office:styles")).into_iter().flat_map(El::elements);
    let named = named.filter(|e| matches!(e.name.as_str(), "draw:gradient" | "draw:stroke-dash")).filter_map(|e| Some((e.attr("draw:name")?, e)));
    let mut w = Writer {
        size: size(chart),
        wb,
        si,
        sheets,
        styles: craft_odf::style::Styles::read(common, Some(root)),
        named: named.collect(),
        local: LocalTable::read(chart),
        by_rows: false,
    };
    let xml = w.chart(chart)?;
    let read = crate::xml::parse(xml.as_bytes()).ok()?;
    let (chart, _) = crate::chart::read_chart_with_budget(&read, budget)?;
    Some((chart, xml))
}

/// The `chart:chart` of a document that is a chart.
pub(super) fn element(root: &El) -> Option<&El> {
    root.child("office:body")?.child("office:chart")?.child("chart:chart")
}

/// How many shapes were drawn over the chart.
pub(super) fn shapes(chart: &El) -> u32 {
    let drawn = |e: &&El| e.name.starts_with("draw:") || e.name == "table:shapes";
    let count = |e: &El| e.elements().filter(drawn).count() as u32;
    count(chart) + chart.child("chart:plot-area").map_or(0, count)
}

fn length(e: &El, name: &str) -> Option<f64> {
    e.attr(name).and_then(length_pt).filter(|v| v.is_finite())
}

fn size(e: &El) -> (f64, f64) {
    let get = |name: &str| length(e, name).unwrap_or(0.0);
    (get("svg:width"), get("svg:height"))
}

fn flag(p: &Properties, name: &str) -> Option<bool> {
    p.get(CHART, name).map(|v| v == "true")
}

fn number(p: &Properties, name: &str) -> Option<f64> {
    p.get(CHART, name)?.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

/// `<c:name val="v"/>`
fn val(name: &str, v: impl std::fmt::Display) -> String {
    format!("<c:{name} val=\"{v}\"/>")
}

fn emu(width: &str) -> i64 {
    // A width of zero is the thinnest line there is.
    length_pt(width).filter(|w| *w > 0.0).map_or(3175, |w| (w * EMU_PER_PT).round().clamp(1.0, 20_116_800.0) as i64)
}

fn solid(color: &str, opacity: Option<&str>) -> String {
    let alpha = opacity.and_then(percent).filter(|a| (0.0..1.0).contains(a)).map(|a| format!("<a:alpha val=\"{}\"/>", (a * 100_000.0).round()));
    format!("<a:solidFill><a:srgbClr val=\"{color}\">{}</a:srgbClr></a:solidFill>", alpha.unwrap_or_default())
}

fn color(p: &Properties, group: &str, name: &str) -> Option<String> {
    p.get(group, name).and_then(rgb).map(|c| format!("{c:06X}"))
}

fn gradient(g: &El) -> String {
    let get = |name: &str| g.attr(name).and_then(rgb).map_or("FFFFFF".into(), |c| format!("{c:06X}"));
    let (start, end) = (get("draw:start-color"), get("draw:end-color"));
    let stop = |at: u32, c: &str| format!("<a:gs pos=\"{at}\"><a:srgbClr val=\"{c}\"/></a:gs>");
    let stops = if g.attr("draw:style") == Some("axial") {
        format!("{}{}{}", stop(0, &end), stop(50_000, &start), stop(100_000, &end))
    } else {
        format!("{}{}", stop(0, &start), stop(100_000, &end))
    };
    // From the top, against the clock; there, from the left and with it.
    let angle = (90.0 - g.attr("draw:angle").and_then(angle_deg).unwrap_or(0.0)).rem_euclid(360.0);
    format!("<a:gradFill><a:gsLst>{stops}</a:gsLst><a:lin ang=\"{}\" scaled=\"0\"/></a:gradFill>", (angle * 60_000.0).round() % 21_600_000.0)
}

/// The preset nearest to a dash given by the lengths of its strokes and gaps, as shares of the line's width.
fn preset_dash(d: &El) -> &'static str {
    let get = |name: &str| d.attr(name).and_then(percent).unwrap_or(0.0);
    let (first, gap) = (get("draw:dots1-length"), get("draw:distance"));
    let mixed = d.attr("draw:dots2").is_some_and(|n| n != "0");
    match () {
        () if mixed && first >= 6.0 => "lgDashDot",
        () if mixed => "dashDot",
        () if first <= 1.5 && gap < 2.5 => "sysDot",
        () if first <= 1.5 => "dot",
        () if first >= 6.0 => "lgDash",
        () if gap < 1.5 => "sysDash",
        () => "dash",
    }
}

fn shape(tag: &str, content: &str) -> String {
    if content.is_empty() { String::new() } else { format!("<c:{tag}>{content}</c:{tag}>") }
}

impl Writer<'_> {
    /// A fill: what the style states, or `absent`. A hatch or picture shows as the plain color the
    /// style gives beside it.
    fn fill(&self, p: &Properties, absent: Option<&str>) -> String {
        let get = |name: &str| p.get(GRAPHIC, name);
        let own = color(p, GRAPHIC, "draw:fill-color");
        match get("draw:fill") {
            Some("none") => return "<a:noFill/>".into(),
            Some("gradient") => {
                if let Some(g) = get("draw:fill-gradient-name").and_then(|n| self.named.get(n)) {
                    return gradient(g);
                }
            }
            _ => {}
        }
        own.as_deref().or(absent).map(|c| solid(c, get("draw:opacity"))).unwrap_or_default()
    }

    /// A line, `<a:ln>`. `shown` is whether there is one when the style does not say.
    fn line(&self, p: &Properties, shown: bool) -> String {
        let get = |name: &str| p.get(GRAPHIC, name);
        let stroke = get("draw:stroke");
        match stroke {
            Some("none") => return "<a:ln><a:noFill/></a:ln>".into(),
            None if !shown => return String::new(),
            _ => {}
        }
        let own = color(p, GRAPHIC, "svg:stroke-color");
        let paint = solid(own.as_deref().unwrap_or("000000"), get("svg:stroke-opacity"));
        let dash = if stroke == Some("dash") {
            let named = get("draw:stroke-dash").and_then(|n| self.named.get(n));
            format!("<a:prstDash val=\"{}\"/>", named.map_or("dash", |d| preset_dash(d)))
        } else {
            String::new()
        };
        format!("<a:ln w=\"{}\">{paint}{dash}</a:ln>", emu(get("svg:stroke-width").unwrap_or("0")))
    }

    /// Where a part of the chart was drawn, `c:layout`, as shares of the chart's size.
    fn layout(&self, e: Option<&El>, plot: bool) -> String {
        let (width, height) = self.size;
        let share = |name: &str, of: f64| Some((length(e?, name)? / of * 1e5).round() / 1e5).filter(|v| (0.0..=1.0).contains(v));
        let (Some(x), Some(y)) = (share("svg:x", width), share("svg:y", height)) else { return String::new() };
        let size = share("svg:width", width).zip(share("svg:height", height)).filter(|(w, h)| *w > 0.0 && *h > 0.0);
        if plot && size.is_none() {
            return String::new();
        }
        let size = size.map(|(w, h)| format!("{}{}", val("w", num(w)), val("h", num(h)))).unwrap_or_default();
        // The size of the plot area is that of the plot, without the axes' labels.
        let target = if plot { "<c:layoutTarget val=\"inner\"/>" } else { "" };
        format!(
            "<c:layout><c:manualLayout>{target}<c:xMode val=\"edge\"/><c:yMode val=\"edge\"/>{}{}{size}</c:manualLayout></c:layout>",
            val("x", num(x)),
            val("y", num(y))
        )
    }

    fn style(&self, e: Option<&El>) -> Properties {
        self.styles.resolve("chart", e.and_then(|e| e.attr("chart:style-name")))
    }

    /// The number format a style names.
    fn format(&self, e: &El) -> Option<String> {
        let chain = self.styles.chain("chart", e.attr("chart:style-name")?);
        let code = self.styles.data_styles().format_code(chain.iter().find_map(|s| s.data_style.as_deref())?)?;
        (!code.is_empty()).then_some(code)
    }

    /// `c:numFmt` for the numbers of `e`.
    fn numbers(&self, e: &El, p: &Properties) -> String {
        let linked = flag(p, "chart:link-data-style-to-source") == Some(true);
        match self.format(e) {
            Some(code) => format!("<c:numFmt formatCode=\"{}\" sourceLinked=\"{}\"/>", esc_attr(&code), u8::from(linked)),
            None => String::new(),
        }
    }

    /// The attributes and children of an `a:rPr` or `a:defRPr`.
    fn font(&self, p: &Properties) -> (String, String) {
        let get = |name: &str| p.get(TEXT, name);
        let (mut attrs, mut inside) = (String::new(), String::new());
        if let Some(size) = get("fo:font-size").and_then(length_pt).filter(|s| (1.0..=4000.0).contains(s)) {
            let _ = write!(attrs, " sz=\"{}\"", (size * 100.0).round());
        }
        if let Some(w) = get("fo:font-weight") {
            let _ = write!(attrs, " b=\"{}\"", u8::from(w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600)));
        }
        if let Some(s) = get("fo:font-style") {
            let _ = write!(attrs, " i=\"{}\"", u8::from(matches!(s, "italic" | "oblique")));
        }
        if let Some(c) = color(p, TEXT, "fo:color") {
            inside.push_str(&solid(&c, None));
        }
        let face = get("fo:font-family").or_else(|| {
            let name = get("style:font-name")?;
            Some(self.styles.font(name).map_or(name, |f| f.family.as_str()))
        });
        if let Some(face) = face.map(|f| f.split(',').next().unwrap_or(f).trim().trim_matches(['\'', '"'])).filter(|f| !f.is_empty()) {
            let _ = write!(inside, "<a:latin typeface=\"{}\"/>", esc_attr(face));
        }
        (attrs, inside)
    }

    /// `a:bodyPr`, turned as the style says.
    fn turned(p: &Properties) -> String {
        // OpenDocument turns against the clock.
        match number(p, "style:rotation-angle").map(|a| (a + 180.0).rem_euclid(360.0) - 180.0) {
            Some(a) => format!("<a:bodyPr rot=\"{}\" vert=\"horz\"/>", (-a * 60_000.0).round().clamp(-5_400_000.0, 5_400_000.0) as i32),
            None => "<a:bodyPr/>".into(),
        }
    }

    /// The font of an element's text, `c:txPr`.
    fn text(&self, p: &Properties) -> String {
        let (attrs, inside) = self.font(p);
        if attrs.is_empty() && inside.is_empty() && p.get(CHART, "style:rotation-angle").is_none() {
            return String::new();
        }
        format!(
            "<c:txPr>{}<a:lstStyle/><a:p><a:pPr><a:defRPr{attrs}>{inside}</a:defRPr></a:pPr><a:endParaRPr lang=\"en-US\"/></a:p></c:txPr>",
            Self::turned(p)
        )
    }

    fn rich(&self, paragraphs: &[String], p: &Properties) -> String {
        let (attrs, inside) = self.font(p);
        let mut x = format!("<c:tx><c:rich>{}<a:lstStyle/>", Self::turned(p));
        for t in paragraphs {
            let _ = write!(
                x,
                "<a:p><a:pPr><a:defRPr{attrs}>{inside}</a:defRPr></a:pPr><a:r><a:rPr lang=\"en-US\"{attrs}>{inside}</a:rPr><a:t>{}</a:t></a:r></a:p>",
                esc(t)
            );
        }
        x.push_str("</c:rich></c:tx>");
        x
    }

    fn title(&self, e: Option<&El>) -> String {
        let Some(e) = e else { return String::new() };
        let p = self.style(Some(e));
        let text: Vec<String> = e.children("text:p").map(plain_text).collect();
        if text.iter().all(|t| t.trim().is_empty()) || flag(&p, "chart:visible") == Some(false) {
            return String::new();
        }
        // Where a title that is turned starts is said of another of its corners.
        let layout = self.layout((number(&p, "style:rotation-angle").unwrap_or(0.0) == 0.0).then_some(e), false);
        let box_ = format!("{}{}", self.fill(&p, None), self.line(&p, false));
        format!("<c:title>{}{}<c:overlay val=\"0\"/>{}</c:title>", self.rich(&text, &p), layout, shape("spPr", &box_))
    }

    /// The cells an address refers to, or the chart's own copy of cells that can't be.
    fn source(&self, address: &str) -> Option<Source> {
        if address.trim().is_empty() {
            return None;
        }
        let parts = address_list(address);
        let single = |a: &str| area(a).is_some_and(|(_, r)| r.start == r.end);
        if let [one] = parts.as_slice()
            && let Some((Some(sheet), r)) = area(one)
            && sheet == LOCAL
            && !self.sheets.contains_key(LOCAL)
        {
            return Some(Source::Values(self.local.range(r)));
        }
        let cells = |a: &&str| {
            let (sheet, r) = area(a)?;
            let name = match &sheet {
                Some(s) => self.sheets.get(s)?,
                None => &self.wb.sheet(self.si)?.name,
            };
            let corner = |c: gridcraft_core::CellRef| format!("${}${}", col_to_letters(c.col), c.row + 1);
            let quoted = gridcraft_formula::quote_sheet(name);
            Some(if r.start == r.end { format!("{quoted}!{}", corner(r.start)) } else { format!("{quoted}!{}:{}", corner(r.start), corner(r.end)) })
        };
        match parts.iter().map(cells).collect::<Option<Vec<_>>>() {
            Some(all) if all.len() == 1 => all.into_iter().next().map(Source::Cells),
            Some(all) => Some(Source::Cells(format!("({})", all.join(",")))),
            // Another document's cells, or those of a sheet that is gone.
            None => {
                let same = address.rsplit_once(':').is_some_and(|(a, b)| a == b);
                self.local.copy(address, self.by_rows, same || single(address)).map(Source::Values)
            }
        }
    }

    /// Numbers (`c:val`, `c:xVal`…).
    fn data(&self, tag: &str, s: Option<&Source>) -> String {
        match s {
            Some(Source::Cells(f)) => num_data(tag, Some(f), None, self.wb, self.si),
            Some(Source::Values(v)) => num_data(tag, Some(&literal(v, true)), None, self.wb, self.si),
            None => num_data(tag, None, None, self.wb, self.si),
        }
    }

    /// Categories: numbers, which are dates more often than not, keep their format.
    fn categories(&self, s: &Source, values: Option<&Source>) -> String {
        match s {
            Source::Values(v) => str_data("cat", &literal(v, false), self.wb, self.si),
            Source::Cells(f) => {
                let own = ref_values(self.wb, self.si, f).unwrap_or_default();
                let numbers = own.iter().any(|v| matches!(v, Value::Number(_))) && own.iter().all(|v| matches!(v, Value::Number(_) | Value::Empty));
                if !numbers {
                    let values = if let Some(Source::Cells(v)) = values { v.as_str() } else { "" };
                    return cat_data(f, values, self.wb, self.si);
                }
                let first = self.wb.reference_areas(self.si, f).and_then(|a| a.first().copied());
                let code = first.and_then(|(si, r)| {
                    let sheet = self.wb.sheet(si)?;
                    let at = r.iter().take(1000).find(|c| matches!(sheet.value(*c), Value::Number(_)))?;
                    let style = sheet.cells.get(at)?.style;
                    Some(self.wb.styles.get(style).num_fmt.as_str().to_string())
                });
                let general = "<c:formatCode>General</c:formatCode>";
                let own = format!("<c:formatCode>{}</c:formatCode>", esc(code.as_deref().unwrap_or("General")));
                num_data("cat", Some(f), None, self.wb, self.si).replacen(general, &own, 1)
            }
        }
    }

    fn chart(&mut self, chart: &El) -> Option<String> {
        let area = chart.child("chart:plot-area")?;
        let class = chart.attr("chart:class").unwrap_or("chart:bar");
        let style = self.style(Some(area));
        self.by_rows = style.get(CHART, "chart:series-source") == Some("rows");
        let mut series: Vec<Series> = area
            .children("chart:series")
            .take(MAX_SERIES)
            .map(|el| Series {
                el,
                kind: Kind::of(class, el.attr("chart:class").unwrap_or("")),
                secondary: el.attr("chart:attached-axis") == Some("secondary-y"),
                style: self.style(Some(el)),
            })
            .collect();
        if series.is_empty() {
            return None;
        }
        // Low, high, close here; high, low, close there.
        let stock: Vec<usize> = (0..series.len()).filter(|i| series.get(*i).is_some_and(|s| s.kind == Kind::Stock)).collect();
        if let [.., low, high, _] = stock.as_slice() {
            series.swap(*low, *high);
        }
        let grouping = if flag(&style, "chart:percentage") == Some(true) {
            "percentStacked"
        } else if flag(&style, "chart:stacked") == Some(true) {
            "stacked"
        } else {
            "standard"
        };
        let bars = series.iter().any(|s| s.kind == Kind::Bar);
        let plot =
            Plot { across: flag(&style, "chart:vertical") == Some(true), grouping, line_grouping: if bars { "standard" } else { grouping }, style };

        let mut x = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
        );
        if self.wb.date_system == DateSystem::D1904 {
            x.push_str("<c:date1904 val=\"1\"/>");
        }
        x.push_str("<c:roundedCorners val=\"0\"/><c:chart>");
        let title = self.title(chart.child("chart:title"));
        let _ = write!(
            x,
            "{title}<c:autoTitleDeleted val=\"{}\"/><c:plotArea>{}",
            u8::from(title.is_empty()),
            self.layout(area.child("chart:coordinate-region"), true)
        );
        self.plot(&mut x, area, &plot, &series);
        let wall = self.style(area.child("chart:wall"));
        let wall = if area.child("chart:wall").is_some() { format!("{}{}", self.fill(&wall, None), self.line(&wall, false)) } else { String::new() };
        x.push_str(&shape("spPr", &wall));
        x.push_str("</c:plotArea>");
        x.push_str(&self.legend(chart, &series));
        let blanks = match plot.style.get(CHART, "chart:treat-empty-cells") {
            Some("use-zero") => "zero",
            Some("ignore") => "span",
            _ => "gap",
        };
        let hidden = flag(&plot.style, "chart:include-hidden-cells") == Some(true);
        let _ = write!(x, "<c:plotVisOnly val=\"{}\"/><c:dispBlanksAs val=\"{blanks}\"/></c:chart>", u8::from(!hidden));
        let p = self.style(Some(chart));
        let edge = self.line(&p, p.get(GRAPHIC, "svg:stroke-color").is_some());
        let edge = if edge.is_empty() { "<a:ln><a:noFill/></a:ln>".into() } else { edge };
        x.push_str(&shape("spPr", &format!("{}{edge}", self.fill(&p, Some("FFFFFF")))));
        x.push_str(&self.text(&p));
        x.push_str("</c:chartSpace>");
        Some(x)
    }

    fn legend(&self, chart: &El, series: &[Series]) -> String {
        let Some(e) = chart.child("chart:legend") else { return String::new() };
        let p = self.style(Some(e));
        if flag(&p, "chart:visible") == Some(false) {
            return String::new();
        }
        let pos = match e.attr("chart:legend-position") {
            Some("top") => "t",
            Some("bottom") => "b",
            Some("start") => "l",
            Some("top-end") => "tr",
            _ => "r",
        };
        let hidden: String = series
            .iter()
            .enumerate()
            .filter(|(_, s)| s.el.attr("loext:hide-legend") == Some("true"))
            .map(|(i, _)| format!("<c:legendEntry><c:idx val=\"{i}\"/><c:delete val=\"1\"/></c:legendEntry>"))
            .collect();
        let look = format!("{}{}", self.fill(&p, None), self.line(&p, p.get(GRAPHIC, "draw:fill").is_some()));
        format!(
            "<c:legend>{}{hidden}{}<c:overlay val=\"0\"/>{}{}</c:legend>",
            val("legendPos", pos),
            self.layout(Some(e), false),
            shape("spPr", &look),
            self.text(&p)
        )
    }

    /// The groups of a plot area and their axes.
    fn plot(&self, x: &mut String, area: &El, plot: &Plot, series: &[Series]) {
        let axis = |dimension: &str, secondary: bool| {
            let named = |a: &&El| a.attr("chart:name").is_some_and(|n| n.starts_with("secondary")) == secondary;
            area.children("chart:axis").find(|a| a.attr("chart:dimension") == Some(dimension) && named(a))
        };
        let categories = axis("x", false).or_else(|| axis("x", true)).and_then(|a| a.child("chart:categories"));
        let categories = categories.and_then(|c| c.attr("table:cell-range-address")).and_then(|a| self.source(a));
        // The x values of a scatter chart's first series are those of the ones that have none.
        let shared = series.iter().find_map(|s| s.el.child("chart:domain"));

        let mut groups: Vec<(Kind, bool, Vec<usize>)> = vec![];
        for (i, s) in series.iter().enumerate() {
            match groups.iter_mut().find(|(k, sec, _)| *k == s.kind && *sec == s.secondary) {
                Some((_, _, members)) => members.push(i),
                None => groups.push((s.kind, s.secondary, vec![i])),
            }
        }
        // The primary axes come first.
        groups.sort_by_key(|(_, secondary, _)| *secondary);
        for (kind, secondary, members) in &groups {
            let sers: String = members
                .iter()
                .filter_map(|i| series.get(*i).map(|s| (*i, s)))
                .map(|(i, s)| self.series(i, s, plot, categories.as_ref(), shared))
                .collect();
            let ids = if *secondary { "<c:axId val=\"3\"/><c:axId val=\"4\"/>" } else { "<c:axId val=\"1\"/><c:axId val=\"2\"/>" };
            let scale = self.style(axis("y", *secondary).or_else(|| axis("y", false)));
            self.group(x, *kind, plot, &scale, &sers, ids);
        }
        for secondary in [false, true] {
            let kinds: Vec<Kind> = groups.iter().filter(|g| g.1 == secondary).map(|g| g.0).collect();
            let Some(first) = kinds.first() else { continue };
            if matches!(first, Kind::Pie | Kind::Ring) {
                continue;
            }
            // Bars beside a scatter chart stand on categories.
            let values = kinds.iter().all(|k| matches!(k, Kind::Scatter | Kind::Bubble));
            let across = plot.across && kinds.contains(&Kind::Bar);
            let between = !kinds.iter().all(|k| matches!(k, Kind::Area | Kind::Scatter | Kind::Bubble));
            self.axis(x, axis("x", secondary), &AxisOf { x: true, secondary, values, across, between: false });
            self.axis(x, axis("y", secondary), &AxisOf { x: false, secondary, values: true, across, between });
        }
    }

    fn group(&self, x: &mut String, kind: Kind, plot: &Plot, scale: &Properties, sers: &str, ids: &str) {
        let grouping = if kind == Kind::Line { plot.line_grouping } else { plot.grouping };
        let _ = match kind {
            Kind::Bar => {
                let stacked = grouping != "standard";
                let gap = number(scale, "chart:gap-width").unwrap_or(100.0).clamp(0.0, 500.0);
                let overlap = number(scale, "chart:overlap").unwrap_or(if stacked { 100.0 } else { 0.0 }).clamp(-100.0, 100.0);
                write!(
                    x,
                    "<c:barChart>{}{}<c:varyColors val=\"0\"/>{sers}{}{}{ids}</c:barChart>",
                    val("barDir", if plot.across { "bar" } else { "col" }),
                    val("grouping", if stacked { grouping } else { "clustered" }),
                    val("gapWidth", gap.round()),
                    val("overlap", overlap.round())
                )
            }
            Kind::Line => {
                write!(x, "<c:lineChart>{}<c:varyColors val=\"0\"/>{sers}<c:marker val=\"1\"/>{ids}</c:lineChart>", val("grouping", grouping))
            }
            Kind::Area => write!(x, "<c:areaChart>{}<c:varyColors val=\"0\"/>{sers}{ids}</c:areaChart>", val("grouping", grouping)),
            Kind::Pie | Kind::Ring => {
                // The first slice starts at the top unless it says so, in degrees against the clock from the right.
                let start = (90.0 - number(&plot.style, "chart:angle-offset").unwrap_or(90.0)).rem_euclid(360.0).round() % 360.0;
                let start = val("firstSliceAng", start);
                if kind == Kind::Pie {
                    write!(x, "<c:pieChart><c:varyColors val=\"1\"/>{sers}{start}</c:pieChart>")
                } else {
                    write!(x, "<c:doughnutChart><c:varyColors val=\"1\"/>{sers}{start}<c:holeSize val=\"50\"/></c:doughnutChart>")
                }
            }
            Kind::Scatter => write!(x, "<c:scatterChart><c:scatterStyle val=\"lineMarker\"/><c:varyColors val=\"0\"/>{sers}{ids}</c:scatterChart>"),
            Kind::Bubble => write!(
                x,
                "<c:bubbleChart><c:varyColors val=\"0\"/>{sers}<c:bubbleScale val=\"100\"/><c:showNegBubbles val=\"0\"/>{ids}</c:bubbleChart>"
            ),
            Kind::Radar | Kind::FilledRadar => {
                let style = if kind == Kind::Radar { "marker" } else { "filled" };
                write!(x, "<c:radarChart>{}<c:varyColors val=\"0\"/>{sers}{ids}</c:radarChart>", val("radarStyle", style))
            }
            Kind::Stock => {
                let candles = flag(&plot.style, "chart:japanese-candle-stick") == Some(true);
                let candles = if candles { "<c:upDownBars><c:gapWidth val=\"150\"/><c:upBars/><c:downBars/></c:upDownBars>" } else { "" };
                write!(x, "<c:stockChart>{sers}<c:hiLowLines/>{candles}{ids}</c:stockChart>")
            }
        };
    }

    fn series(&self, i: usize, s: &Series, plot: &Plot, categories: Option<&Source>, shared: Option<&El>) -> String {
        let p = &s.style;
        let get = |name: &str| p.get(CHART, name).or_else(|| plot.style.get(CHART, name));
        let mut x = format!("<c:ser><c:idx val=\"{i}\"/><c:order val=\"{i}\"/>");
        match s.el.attr("chart:label-cell-address").and_then(|a| self.source(a)) {
            Some(Source::Cells(f)) => x.push_str(&str_data("tx", &f, self.wb, self.si)),
            Some(Source::Values(v)) => {
                let name: Vec<String> = v.into_iter().flatten().collect();
                let _ = write!(x, "<c:tx><c:v>{}</c:v></c:tx>", esc(&name.join(" ")));
            }
            None => {
                if let Some(name) = s.el.attr("loext:label-string") {
                    let name = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')).unwrap_or(name);
                    let _ = write!(x, "<c:tx><c:v>{}</c:v></c:tx>", esc(name));
                }
            }
        }
        let own = color(p, GRAPHIC, "svg:stroke-color");
        if s.kind.lines() {
            x.push_str(&shape("spPr", &self.line(p, s.kind != Kind::Stock)));
            let marker = marker(&get, p, own.as_deref());
            x.push_str(&marker);
        } else {
            x.push_str(&shape("spPr", &format!("{}{}", self.fill(p, None), self.line(p, true))));
            if matches!(s.kind, Kind::Bar | Kind::Bubble) {
                x.push_str("<c:invertIfNegative val=\"0\"/>");
            }
        }
        self.points(&mut x, s, &get);
        if matches!(s.kind, Kind::Bar | Kind::Line | Kind::Area | Kind::Scatter | Kind::Bubble) {
            for t in s.el.children("chart:regression-curve").take(16) {
                x.push_str(&self.trendline(t));
            }
            for e in s.el.children("chart:error-indicator").take(2) {
                x.push_str(&self.error_bars(e, s.kind));
            }
        }
        let values = s.el.attr("chart:values-cell-range-address").and_then(|a| self.source(a));
        let domains: Vec<Source> =
            s.el.children("chart:domain").filter_map(|d| d.attr("table:cell-range-address")).filter_map(|a| self.source(a)).collect();
        let smooth = u8::from(get("chart:interpolation").is_some_and(|v| v.contains("spline")));
        match s.kind {
            Kind::Scatter => {
                let shared = shared.and_then(|d| d.attr("table:cell-range-address")).and_then(|a| self.source(a));
                if let Some(at) = domains.first().or(shared.as_ref()).or(categories) {
                    x.push_str(&self.data("xVal", Some(at)));
                }
                x.push_str(&self.data("yVal", values.as_ref()));
                let _ = write!(x, "<c:smooth val=\"{smooth}\"/>");
            }
            Kind::Bubble => {
                // The first domain is the height and the second how far along.
                if let Some(at) = domains.get(1) {
                    x.push_str(&self.data("xVal", Some(at)));
                }
                x.push_str(&self.data("yVal", domains.first()));
                x.push_str(&self.data("bubbleSize", values.as_ref()));
                x.push_str("<c:bubble3D val=\"0\"/>");
            }
            _ => {
                if let Some(c) = categories {
                    x.push_str(&self.categories(c, values.as_ref()));
                }
                x.push_str(&self.data("val", values.as_ref()));
                if s.kind == Kind::Line {
                    let _ = write!(x, "<c:smooth val=\"{smooth}\"/>");
                }
            }
        }
        x.push_str("</c:ser>");
        x
    }

    /// The points with a look of their own, and the labels of all.
    fn points<'a>(&'a self, x: &mut String, s: &Series, get: &dyn Fn(&str) -> Option<&'a str>) {
        let mut labels = String::new();
        let mut at = 0u32;
        for e in s.el.children("chart:data-point") {
            let first = at;
            let count = e.attr("chart:repeated").and_then(|n| n.parse::<u32>().ok()).unwrap_or(1);
            at = at.saturating_add(count);
            if e.attr("chart:style-name").is_none() && e.child("chart:data-label").is_none() {
                continue;
            }
            let p = self.style(Some(e));
            let look = if s.kind.lines() {
                let own = color(&p, GRAPHIC, "svg:stroke-color");
                let mark = p.get(CHART, "chart:symbol-type").is_some_and(|t| t != "automatic");
                let mark = if mark { marker(&|n| p.get(CHART, n), &p, own.as_deref()) } else { String::new() };
                let own = p.get(GRAPHIC, "draw:stroke").is_some() || own.is_some();
                format!("{mark}<c:bubble3D val=\"0\"/>{}", if own { shape("spPr", &self.line(&p, true)) } else { String::new() })
            } else {
                let offset = p.get(CHART, "chart:pie-offset").and_then(|o| o.trim_end_matches('%').parse::<u32>().ok()).filter(|o| *o > 0);
                let offset = offset.map(|o| val("explosion", o.min(400))).unwrap_or_default();
                let negative = if s.kind == Kind::Bar { "<c:invertIfNegative val=\"0\"/>" } else { "" };
                let look = shape("spPr", &format!("{}{}", self.fill(&p, None), self.line(&p, false)));
                if look.is_empty() && offset.is_empty() { String::new() } else { format!("{negative}<c:bubble3D val=\"0\"/>{offset}{look}") }
            };
            // A style that says nothing a point can differ in is the series' own.
            let differs = look.contains("spPr") || look.contains("explosion") || look.contains("marker");
            let text: Vec<String> = e.child("chart:data-label").into_iter().flat_map(|l| l.children("text:p")).map(plain_text).collect();
            let label = p.get(CHART, "chart:data-label-number").is_some() || text.iter().any(|t| !t.is_empty());
            for i in first..at.min(MAX_POINTS) {
                if differs {
                    let _ = write!(x, "<c:dPt><c:idx val=\"{i}\"/>{look}</c:dPt>");
                }
                if label {
                    let _ = write!(labels, "<c:dLbl><c:idx val=\"{i}\"/>");
                    // A label with a text of its own is there whatever else it shows.
                    let shown = self.label(e, &p, s, &|n| p.get(CHART, n));
                    let written = || text.iter().any(|t| !t.is_empty()).then(|| (String::new(), show(true, false, false)));
                    match shown.or_else(written) {
                        Some((look, flags)) => {
                            let rich = if text.iter().any(|t| !t.is_empty()) { self.rich(&text, &p) } else { String::new() };
                            let _ = write!(labels, "{rich}{look}{flags}");
                        }
                        None => labels.push_str("<c:delete val=\"1\"/>"),
                    }
                    labels.push_str("</c:dLbl>");
                }
            }
        }
        let own = self.label(s.el, &s.style, s, get);
        if own.is_some() || !labels.is_empty() {
            let (look, flags) = own.unwrap_or_else(|| (String::new(), show(false, false, false)));
            let _ = write!(x, "<c:dLbls>{labels}{look}{flags}</c:dLbls>");
        }
    }

    /// A label's look, and what it shows. `None` for no label.
    fn label<'a>(&self, e: &El, p: &Properties, s: &Series, get: &dyn Fn(&str) -> Option<&'a str>) -> Option<(String, String)> {
        let (value, share) = match get("chart:data-label-number") {
            Some("value") => (true, false),
            Some("percentage") => (false, true),
            Some("value-and-percentage") => (true, true),
            _ => (false, false),
        };
        let category = get("chart:data-label-text") == Some("true");
        if !value && !share && !category {
            return None;
        }
        // Excel refuses a file that puts a label where its chart has no such place.
        let place = match (s.kind, get("chart:label-position")) {
            (Kind::Bar | Kind::Pie, Some("outside")) => "outEnd",
            (Kind::Bar | Kind::Pie, Some("inside")) => "inEnd",
            (Kind::Bar, Some("near-origin")) => "inBase",
            (Kind::Pie, Some("avoid-overlap")) => "bestFit",
            (Kind::Bar | Kind::Pie | Kind::Line | Kind::Scatter | Kind::Bubble, Some("center")) => "ctr",
            (Kind::Line | Kind::Scatter | Kind::Bubble, Some("top")) => "t",
            (Kind::Line | Kind::Scatter | Kind::Bubble, Some("bottom")) => "b",
            (Kind::Line | Kind::Scatter | Kind::Bubble, Some("left")) => "l",
            (Kind::Line | Kind::Scatter | Kind::Bubble, Some("right")) => "r",
            _ => "",
        };
        let place = if place.is_empty() || place == "outEnd" && s.kind == Kind::Bar { String::new() } else { val("dLblPos", place) };
        let look = format!("{}{}{place}", self.numbers(e, p), self.text(p));
        Some((look, show(value, category, share)))
    }

    fn trendline(&self, e: &El) -> String {
        let p = self.style(Some(e));
        let get = |name: &str| p.get(CHART, name);
        let mut x = String::from("<c:trendline>");
        if let Some(n) = get("chart:regression-name").filter(|n| !n.is_empty()) {
            let _ = write!(x, "<c:name>{}</c:name>", esc(n));
        }
        x.push_str(&shape("spPr", &self.line(&p, true)));
        let (kind, extra) = match get("chart:regression-type") {
            Some("logarithmic") => ("log", String::new()),
            Some("exponential") => ("exp", String::new()),
            Some("power") => ("power", String::new()),
            Some("polynomial") => {
                let order = number(&p, "loext:regression-max-degree").or_else(|| number(&p, "chart:regression-max-degree"));
                ("poly", val("order", order.unwrap_or(2.0).clamp(2.0, 6.0) as u8))
            }
            Some("moving-average") => {
                let period = number(&p, "loext:regression-period").or_else(|| number(&p, "chart:regression-period"));
                ("movingAvg", val("period", period.unwrap_or(2.0).clamp(2.0, 255.0) as u8))
            }
            _ => ("linear", String::new()),
        };
        let _ = write!(x, "<c:trendlineType val=\"{kind}\"/>{extra}");
        for (tag, name) in [("forward", "regression-extrapolate-forward"), ("backward", "regression-extrapolate-backward")] {
            let n = number(&p, &format!("loext:{name}")).or_else(|| number(&p, &format!("chart:{name}")));
            if let Some(n) = n.filter(|n| *n > 0.0) {
                x.push_str(&val(tag, num(n)));
            }
        }
        let forced = ["loext:regression-force-intercept", "chart:regression-force-intercept"].iter().any(|n| flag(&p, n) == Some(true));
        let at = number(&p, "loext:regression-intercept-value").or_else(|| number(&p, "chart:regression-intercept-value"));
        if forced && !matches!(kind, "log" | "power" | "movingAvg") {
            x.push_str(&val("intercept", num(at.unwrap_or(0.0))));
        }
        let equation = e.child("chart:equation");
        let shows = |name: &str| equation.and_then(|e| e.attr(name)) == Some("true");
        let _ = write!(
            x,
            "{}{}</c:trendline>",
            val("dispRSqr", u8::from(shows("chart:display-r-square"))),
            val("dispEq", u8::from(shows("chart:display-equation")))
        );
        x
    }

    fn error_bars(&self, e: &El, kind: Kind) -> String {
        let p = self.style(Some(e));
        let get = |name: &str| p.get(CHART, name);
        let shown = |name: &str| flag(&p, name) == Some(true);
        let sides = match (shown("chart:error-upper-indicator"), shown("chart:error-lower-indicator")) {
            (true, true) => "both",
            (true, false) => "plus",
            (false, true) => "minus",
            _ => return String::new(),
        };
        let range = |name: &str| get(name).and_then(|a| self.source(a));
        let (category, data) = match get("chart:error-category") {
            Some("cell-range") => {
                let (upper, lower) = (range("chart:error-upper-range"), range("chart:error-lower-range"));
                if upper.is_none() && lower.is_none() {
                    return String::new();
                }
                let side = |tag: &str, s: Option<Source>| s.map(|s| self.data(tag, Some(&s))).unwrap_or_default();
                ("cust", format!("{}{}", side("plus", upper), side("minus", lower)))
            }
            Some("percentage") => ("percentage", val("val", num(number(&p, "chart:error-percentage").unwrap_or(0.0)))),
            Some("standard-deviation") => ("stdDev", val("val", 1)),
            Some("standard-error") => ("stdErr", String::new()),
            Some("constant") => {
                let n = number(&p, "chart:error-upper-limit").or_else(|| number(&p, "chart:error-lower-limit"));
                ("fixedVal", val("val", num(n.unwrap_or(0.0))))
            }
            _ => return String::new(),
        };
        let direction = if matches!(kind, Kind::Scatter | Kind::Bubble) || e.attr("chart:dimension") == Some("x") {
            val("errDir", if e.attr("chart:dimension") == Some("x") { "x" } else { "y" })
        } else {
            String::new()
        };
        format!(
            "<c:errBars>{direction}{}{}<c:noEndCap val=\"0\"/>{data}{}</c:errBars>",
            val("errBarType", sides),
            val("errValType", category),
            shape("spPr", &self.line(&p, true))
        )
    }

    fn axis(&self, x: &mut String, e: Option<&El>, of: &AxisOf) {
        let p = self.style(e);
        let get = |name: &str| p.get(CHART, name);
        let (id, cross) = match (of.x, of.secondary) {
            (true, false) => (1, 2),
            (false, false) => (2, 1),
            (true, true) => (3, 4),
            (false, true) => (4, 3),
        };
        let dates = of.x && !of.values && e.and_then(|e| e.attr("chartooo:axis-type")) == Some("date");
        let tag = if of.values {
            "valAx"
        } else if dates {
            "dateAx"
        } else {
            "catAx"
        };
        let end = get("chart:axis-position") == Some("end") || of.secondary && !of.x;
        let place = match (of.x != of.across, end) {
            (true, false) => "b",
            (true, true) => "t",
            (false, false) => "l",
            (false, true) => "r",
        };
        let deleted = e.is_none() || flag(&p, "chart:visible") == Some(false);
        let _ = write!(x, "<c:{tag}><c:axId val=\"{id}\"/><c:scaling>");
        if flag(&p, "chart:logarithmic") == Some(true) {
            x.push_str("<c:logBase val=\"10\"/>");
        }
        x.push_str(&val("orientation", if flag(&p, "chart:reverse-direction") == Some(true) { "maxMin" } else { "minMax" }));
        // The bounds of categories are not kept: they count from one.
        if of.values || dates {
            for (tag, name) in [("max", "chart:maximum"), ("min", "chart:minimum")] {
                if let Some(n) = number(&p, name) {
                    x.push_str(&val(tag, num(n)));
                }
            }
        }
        let _ = write!(x, "</c:scaling>{}{}", val("delete", u8::from(deleted)), val("axPos", place));
        for g in e.into_iter().flat_map(|e| e.children("chart:grid")) {
            let gp = self.style(Some(g));
            let tag = if g.attr("chart:class") == Some("minor") { "minorGridlines" } else { "majorGridlines" };
            let _ = write!(x, "<c:{tag}>{}</c:{tag}>", shape("spPr", &self.line(&gp, true)));
        }
        x.push_str(&self.title(e.and_then(|e| e.child("chart:title"))));
        if let Some(e) = e {
            x.push_str(&self.numbers(e, &p));
        }
        let ticks = |inner: &str, outer: &str, absent: bool| match (flag(&p, inner) == Some(true), flag(&p, outer).unwrap_or(absent)) {
            (true, true) => "cross",
            (true, false) => "in",
            (false, true) => "out",
            (false, false) => "none",
        };
        x.push_str(&val("majorTickMark", ticks("chart:tick-marks-major-inner", "chart:tick-marks-major-outer", true)));
        x.push_str(&val("minorTickMark", ticks("chart:tick-marks-minor-inner", "chart:tick-marks-minor-outer", false)));
        let labels = match get("chart:axis-label-position") {
            _ if flag(&p, "chart:display-label") == Some(false) => "none",
            Some("outside-start") => "low",
            Some("outside-end") => "high",
            _ => "nextTo",
        };
        x.push_str(&val("tickLblPos", labels));
        x.push_str(&shape("spPr", &self.line(&p, true)));
        x.push_str(&self.text(&p));
        x.push_str(&val("crossAx", cross));
        x.push_str(&match get("chart:axis-position") {
            Some("start") => val("crosses", "min"),
            Some("end") => val("crosses", "max"),
            Some(n) => match n.trim().parse::<f64>() {
                Ok(n) if n.is_finite() && n != 0.0 => val("crossesAt", num(n)),
                _ => val("crosses", "autoZero"),
            },
            None => val("crosses", if of.secondary && !of.x { "max" } else { "autoZero" }),
        });
        let step = number(&p, "chart:interval-major").filter(|n| *n > 0.0);
        match tag {
            "valAx" => {
                x.push_str(&val("crossBetween", if of.between { "between" } else { "midCat" }));
                if let Some(step) = step {
                    x.push_str(&val("majorUnit", num(step)));
                    if let Some(parts) = number(&p, "chart:interval-minor-divisor").filter(|n| *n >= 1.0) {
                        x.push_str(&val("minorUnit", num(step / parts)));
                    }
                }
            }
            "dateAx" => x.push_str("<c:auto val=\"0\"/><c:lblOffset val=\"100\"/>"),
            _ => x.push_str("<c:auto val=\"1\"/><c:lblAlgn val=\"ctr\"/><c:lblOffset val=\"100\"/><c:noMultiLvlLbl val=\"0\"/>"),
        }
        let _ = write!(x, "</c:{tag}>");
    }
}

/// Which axis of a plot area it is.
struct AxisOf {
    x: bool,
    secondary: bool,
    values: bool,
    /// The bars run across: the categories stand at the left.
    across: bool,
    between: bool,
}

fn show(value: bool, category: bool, share: bool) -> String {
    format!(
        "<c:showLegendKey val=\"0\"/><c:showVal val=\"{}\"/><c:showCatName val=\"{}\"/><c:showSerName val=\"0\"/><c:showPercent val=\"{}\"/><c:showBubbleSize val=\"0\"/>",
        u8::from(value),
        u8::from(category),
        u8::from(share)
    )
}

fn marker<'a>(get: &dyn Fn(&str) -> Option<&'a str>, p: &Properties, stroke: Option<&str>) -> String {
    let symbol = match get("chart:symbol-type") {
        None | Some("none") => return "<c:marker><c:symbol val=\"none\"/></c:marker>".into(),
        Some("named-symbol") => match get("chart:symbol-name") {
            Some("diamond" | "bow-tie" | "hourglass") => "diamond",
            Some("arrow-up" | "arrow-down" | "arrow-left" | "arrow-right") => "triangle",
            Some("circle") => "circle",
            Some("star" | "asterisk") => "star",
            Some("x") => "x",
            Some("plus") => "plus",
            Some("horizontal-bar") => "dash",
            Some("vertical-bar") => "dot",
            _ => "square",
        },
        Some(_) => return String::new(),
    };
    let size = get("chart:symbol-width").and_then(length_pt).map(|s| val("size", s.round().clamp(2.0, 72.0))).unwrap_or_default();
    let fill = color(p, GRAPHIC, "draw:fill-color");
    let fill = fill.as_deref().or(stroke).map(|c| solid(c, None)).unwrap_or_default();
    format!("<c:marker><c:symbol val=\"{symbol}\"/>{size}{}</c:marker>", shape("spPr", &fill))
}
