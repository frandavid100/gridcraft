//! Styles: what a cell, column, row or text style of the file shows, as the model's.
//!
//! `craft-odf` reads the styles and merges a style with its ancestors; this gives its properties
//! their meaning for a cell, as LibreOffice shows them and as it would write them to an `.xlsx`
//! file.

use std::collections::HashMap;

use craft_odf::number::Kind;
use craft_odf::style::{PageLayout, Properties};
use craft_odf::units::{Border, angle_deg, border, length_pt, percent, rgb};
use craft_xml::El;
use gridcraft_model::{
    BorderLine, BorderStyle, Borders, Color, Fill, Font, HAlign, NumFmt, ReadingOrder, Sheet, Style, StyleId, StyleTable, Underline, VAlign,
    VertAlign, Visibility, Workbook,
};

const CELL: &str = "style:table-cell-properties";
const TEXT: &str = "style:text-properties";
const PARAGRAPH: &str = "style:paragraph-properties";
/// What LibreOffice uses where no style names a font.
const FONT: &str = "Liberation Sans";
const FONT_SIZE: f32 = 10.0;
/// Excel's codes for a date, and a date and time, in the order of the reader's region.
const SHORT_DATE: &str = "m/d/yyyy";
const SHORT_DATE_TIME: &str = "m/d/yyyy h:mm";
/// Common styles kept as the workbook's named cell styles.
const MAX_NAMED: usize = 1000;

/// A column style's width in points, and a row style's height and whether it follows the content.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Line {
    pub size: Option<f64>,
    pub optimal: bool,
    /// A page break stands before it.
    pub page_break: bool,
}

#[derive(Default)]
pub(super) struct Styles {
    odf: craft_odf::style::Styles,
    cells: HashMap<String, StyleId>,
    /// A cell style with the format its value's type shows where the style has none.
    typed: HashMap<(StyleId, &'static str), StyleId>,
    lines: HashMap<(bool, String), Line>,
    fonts: HashMap<(StyleId, String), Option<Font>>,
    /// The automatic styles of `styles.xml`, which its headers and footers use.
    pages: craft_odf::style::Styles,
    /// The data styles that show a date in the order of the reader's own region, with their code,
    /// and the ones a language writes with two digits in each place.
    short_dates: HashMap<String, String>,
    /// The font LibreOffice measures indents with: the Normal style's.
    normal: Font,
    /// The gradients and dashes drawings use, by name.
    named: HashMap<String, El>,
}

impl Styles {
    /// The styles of `styles.xml`. The workbook's Normal style becomes the file's.
    pub fn new(xml: Option<&El>, wb: &mut Workbook) -> Styles {
        let mut s = Styles { odf: craft_odf::style::Styles::read(xml, None), pages: craft_odf::style::Styles::read(None, xml), ..Styles::default() };
        let common = xml.and_then(|x| x.child("office:styles"));
        s.dates(common);
        s.name(common);
        let normal = s.read("Default");
        s.normal = normal.font.clone();
        wb.styles = StyleTable::with_default(normal);
        for e in common.iter().flat_map(|c| c.children("style:style")).filter(|e| e.attr("style:family") == Some("table-cell")) {
            let Some(name) = e.attr("style:name") else { continue };
            // Not a style anyone chose: the parts of conditional formats, and Normal itself.
            if name == "Default" || name.starts_with("ConditionalStyle_") || name.starts_with("ExtConditionalStyle_") {
                continue;
            }
            if wb.cell_styles.len() >= MAX_NAMED {
                break;
            }
            let shown = e.attr("style:display-name").unwrap_or(name);
            let shown = shown.strip_prefix("Excel Built-in ").unwrap_or(shown);
            if shown != "Normal" && !wb.cell_styles.iter().any(|(n, _)| n == shown) {
                let style = s.read(name);
                wb.cell_styles.push((shown.to_string(), style));
            }
        }
        s
    }

    /// The styles of a document that is only drawn: a chart.
    pub fn of_chart(common: Option<&El>, root: &El) -> Styles {
        let mut s = Styles { odf: craft_odf::style::Styles::read(common, Some(root)), ..Styles::default() };
        s.name(common.and_then(|c| c.child("office:styles")));
        s
    }

    /// Notes what `common` names that is not a style.
    fn name(&mut self, common: Option<&El>) {
        for e in common.into_iter().flat_map(El::elements).filter(|e| matches!(e.name.as_str(), "draw:gradient" | "draw:stroke-dash")) {
            if let Some(name) = e.attr("draw:name") {
                self.named.insert(name.to_string(), e.clone());
            }
        }
    }

    /// The gradient or dash `name`.
    pub fn named(&self, name: &str) -> Option<&El> {
        self.named.get(name)
    }

    /// The fonts or automatic styles of `content.xml`, which come before the tables.
    pub fn add(&mut self, el: &El) {
        match el.name.as_str() {
            "office:font-face-decls" => self.odf.add_fonts(el),
            "office:automatic-styles" => {
                self.dates(Some(el));
                self.odf.add_automatic(el);
            }
            _ => {}
        }
    }

    /// Notes the short dates among the data styles of `list`.
    fn dates(&mut self, list: Option<&El>) {
        for e in list.iter().flat_map(|l| l.children("number:date-style")) {
            if e.attr("number:automatic-order") != Some("true") {
                continue;
            }
            let fields: Vec<&str> = e.elements().map(|f| f.name.as_str()).filter(|n| *n != "number:text").collect();
            let numbers = e.children("number:month").all(|m| m.attr("number:textual") != Some("true"));
            let year = e.children("number:year").all(|y| y.attr("number:style") == Some("long"));
            let plain = e.children("number:text").all(|t| t.text().chars().all(|c| !c.is_alphanumeric()));
            // The language's own short date: no place says that it is long, and all are padded.
            if let Some(name) = e.attr("style:name")
                && e.attr("number:format-source") == Some("language")
                && fields.len() == 3
                && numbers
                && e.children("number:text").all(|t| t.text().chars().all(|c| "/-. ".contains(c)))
                && !e.elements().any(|f| f.attr("number:style").is_some())
            {
                let place = |f: &El| match f.name.as_str() {
                    "number:day" => "dd".to_string(),
                    "number:month" => "mm".to_string(),
                    "number:year" => "yy".to_string(),
                    _ => f.text().to_string(),
                };
                self.short_dates.insert(name.to_string(), e.elements().map(place).collect());
                continue;
            }
            // One of a language of its own keeps that language's order.
            if e.attr("number:language").is_some() {
                continue;
            }
            if let Some(name) = e.attr("style:name")
                && let Some((date, time)) = fields.split_at_checked(3)
                && ["number:day", "number:month", "number:year"].iter().all(|f| date.contains(f))
                && numbers
                && year
                && plain
            {
                let code = match time {
                    [] => SHORT_DATE,
                    ["number:hours", "number:minutes"] => SHORT_DATE_TIME,
                    _ => continue,
                };
                self.short_dates.insert(name.to_string(), code.to_string());
            }
        }
    }

    /// The cell style `name`.
    pub fn cell(&mut self, wb: &mut Workbook, name: &str) -> StyleId {
        if let Some(id) = self.cells.get(name) {
            return *id;
        }
        let id = wb.styles.intern(self.read(name));
        self.cells.insert(name.to_string(), id);
        id
    }

    /// `id`, showing `code` when it has no number format of its own.
    pub fn typed(&mut self, wb: &mut Workbook, id: StyleId, code: &'static str) -> StyleId {
        if !wb.styles.get(id).num_fmt.is_general() {
            return id;
        }
        *self.typed.entry((id, code)).or_insert_with(|| wb.styles.derive(id, |s| s.num_fmt = NumFmt::new(code)))
    }

    /// The column or row style `name`.
    pub fn line(&mut self, row: bool, name: &str) -> Line {
        if let Some(l) = self.lines.get(&(row, name.to_string())) {
            return *l;
        }
        let (family, group, size, optimal) = if row {
            ("table-row", "style:table-row-properties", "style:row-height", "style:use-optimal-row-height")
        } else {
            ("table-column", "style:table-column-properties", "style:column-width", "style:use-optimal-column-width")
        };
        let p = self.odf.resolve(family, Some(name));
        let line = Line {
            size: p.get(group, size).and_then(length_pt).filter(|s| *s >= 0.0),
            // Without the attribute a row has the height it states.
            optimal: p.get(group, optimal) == Some("true"),
            page_break: p.get(group, "fo:break-before") == Some("page"),
        };
        self.lines.insert((row, name.to_string()), line);
        line
    }

    /// What the table style `name` says of its sheet.
    pub fn table(&self, name: &str, sheet: &mut Sheet) {
        let p = self.odf.resolve("table", Some(name));
        let get = |attr: &str| p.get("style:table-properties", attr);
        if get("table:display") == Some("false") {
            sheet.visibility = Visibility::Hidden;
        }
        sheet.right_to_left = get("style:writing-mode") == Some("rl-tb");
        sheet.tab_color = get("table:tab-color").or_else(|| get("tableooo:tab-color")).and_then(rgb).map(Color::Rgb);
    }

    /// The font a text style gives part of a cell of style `cell`, or `None` for the cell's own.
    pub fn run(&mut self, wb: &Workbook, cell: StyleId, name: &str) -> Option<Font> {
        let key = (cell, name.to_string());
        if let Some(f) = self.fonts.get(&key) {
            return f.clone();
        }
        let own = &wb.styles.get(cell).font;
        let mut font = own.clone();
        for s in self.odf.chain("text", name).into_iter().rev() {
            font = self.font(&s.properties, font);
        }
        let font = (font != *own).then_some(font);
        self.fonts.insert(key, font.clone());
        font
    }

    /// The style of a text the file gives in `text-properties`, on top of `base`.
    fn font(&self, p: &Properties, mut f: Font) -> Font {
        let get = |name: &str| p.get(TEXT, name);
        let face = get("style:font-name").and_then(|n| self.odf.font(n));
        // The name of a face the file does not declare is the font's own.
        let named = get("fo:font-family").or_else(|| face.map(|x| x.family.as_str())).or_else(|| get("style:font-name"));
        if let Some(name) = named.map(first_family).filter(|n| !n.is_empty()) {
            if name != f.name {
                f.name = name;
                f.charset = None;
            }
            f.minor = false;
            f.family = match get("style:font-family-generic").or_else(|| face.and_then(|x| x.generic.as_deref())) {
                Some("roman") => Some(1),
                Some("modern") => Some(3),
                Some("script") => Some(4),
                Some("decorative") => Some(5),
                Some("swiss") => Some(2),
                _ => None,
            };
        }
        if let Some(s) = get("fo:font-size") {
            let size = length_pt(s).or_else(|| percent(s).map(|p| p * f64::from(f.size)));
            if let Some(size) = size.filter(|s| (1.0..=409.0).contains(s)) {
                // A size of a tenth of a point is as fine as LibreOffice writes it.
                f.size = ((size * 10.0).round() / 10.0) as f32;
            }
        }
        if let Some(w) = get("fo:font-weight") {
            f.bold = w == "bold" || w.parse::<u32>().is_ok_and(|w| w >= 600);
        }
        if let Some(s) = get("fo:font-style") {
            f.italic = matches!(s, "italic" | "oblique");
        }
        let line = |style: &str, kind: &str| {
            let (style, kind) = (get(style), get(kind));
            (style.is_some() || kind.is_some()).then(|| (style != Some("none") && kind != Some("none"), kind == Some("double")))
        };
        if let Some((on, double)) = line("style:text-underline-style", "style:text-underline-type") {
            f.underline = match (on, double) {
                (false, _) => Underline::None,
                (true, true) => Underline::Double,
                (true, false) => Underline::Single,
            };
        }
        if let Some((on, _)) = line("style:text-line-through-style", "style:text-line-through-type") {
            f.strike = on;
        }
        if get("style:use-window-font-color") == Some("true") {
            f.color = Color::Auto;
        } else if let Some(c) = get("fo:color").and_then(rgb) {
            f.color = Color::Rgb(c);
        }
        if let Some(pos) = get("style:text-position") {
            let height = pos.split_whitespace().next().unwrap_or_default();
            f.vert = match (height, percent(height)) {
                ("super", _) => VertAlign::Superscript,
                ("sub", _) => VertAlign::Subscript,
                (_, Some(h)) if h > 0.0 => VertAlign::Superscript,
                (_, Some(h)) if h < 0.0 => VertAlign::Subscript,
                _ => VertAlign::Baseline,
            };
        }
        if let Some(o) = get("style:text-outline") {
            f.outline = o == "true";
        }
        if let Some(s) = get("fo:text-shadow") {
            f.shadow = s != "none";
        }
        f
    }

    /// Everything the cell style `name` shows.
    pub fn read(&self, name: &str) -> Style {
        let p = self.odf.resolve("table-cell", Some(name));
        // Style by style: a font can be named in two ways, and the nearest one that does counts.
        let mut font = Font { name: FONT.into(), size: FONT_SIZE, minor: false, ..Font::default() };
        for s in self.odf.default_style("table-cell").into_iter().chain(self.odf.chain("table-cell", name).into_iter().rev()) {
            font = self.font(&s.properties, font);
        }
        let mut st = Style { font, ..Style::default() };
        let get = |attr: &str| p.get(CELL, attr);
        if let Some(c) = get("fo:background-color").and_then(rgb) {
            st.fill = Fill::solid(Color::Rgb(c));
        }
        st.borders = borders(&p);
        self.alignment(&p, &mut st);
        if let Some(protect) = get("style:cell-protect") {
            st.protection.locked = !matches!(protect, "none" | "formula-hidden");
            st.protection.hidden = protect.contains("hidden");
        }
        if let Some(code) = self.number_format(name) {
            st.num_fmt = NumFmt::new(&code);
        }
        st
    }

    /// What the style a conditional format applies changes in a cell: only what it states.
    pub fn differential(&self, name: &str) -> Style {
        let mut st = Style::default();
        let own = Font::default();
        let mut chain = self.odf.chain("table-cell", name);
        chain.retain(|s| s.name != "Default");
        let stated = |attrs: &[&str]| chain.iter().any(|s| attrs.iter().any(|a| s.properties.get(TEXT, a).is_some()));
        let mut font = own.clone();
        for s in chain.iter().rev() {
            font = self.font(&s.properties, font);
        }
        font.minor = own.minor;
        let d = &mut st.dxf_stated;
        d.bold = !font.bold && stated(&["fo:font-weight"]);
        d.italic = !font.italic && stated(&["fo:font-style"]);
        d.strike = !font.strike && stated(&["style:text-line-through-style", "style:text-line-through-type"]);
        d.underline = font.underline == Underline::None && stated(&["style:text-underline-style", "style:text-underline-type"]);
        d.size = font.size == own.size && stated(&["fo:font-size"]);
        d.name = font.name == own.name && stated(&["style:font-name", "fo:font-family"]);
        st.font = font;
        for s in chain.iter().rev() {
            if let Some(c) = s.properties.get(CELL, "fo:background-color") {
                st.fill = rgb(c).map(|c| Fill::solid(Color::Rgb(c))).unwrap_or_default();
            }
            let b = borders(&s.properties);
            if b != Borders::default() {
                st.borders = b;
            }
        }
        let data = chain.iter().find_map(|s| s.data_style.as_deref());
        if let Some(code) = data.and_then(|d| self.odf.data_styles().format_code(d)).filter(|c| !c.is_empty() && c != "General") {
            st.num_fmt = NumFmt::new(&code);
        }
        st
    }

    /// The conditions of a cell style, each with the style it applies.
    pub fn conditions(&self, name: &str) -> &[craft_odf::style::Map] {
        self.odf.style("table-cell", name).map_or(&[], |s| &s.maps)
    }

    /// The page a sheet of table style `name` is printed on: its master page and layout.
    pub fn page(&self, name: &str) -> Option<(&El, &PageLayout)> {
        let master = self.odf.chain("table", name).into_iter().find_map(|s| s.master_page.as_deref())?;
        let master = self.odf.master_page(master)?;
        Some((master, self.odf.page_layout(master.attr("style:page-layout-name")?)?))
    }

    /// The properties of a drawing.
    pub fn graphic(&self, name: Option<&str>) -> Properties {
        self.odf.resolve("graphic", name)
    }

    /// The properties of a paragraph of a drawing.
    pub fn paragraph(&self, name: &str) -> Properties {
        self.odf.resolve("paragraph", Some(name))
    }

    /// The color a drawing is filled with: the first of a gradient's. `None` for no fill.
    pub fn fill_color(&self, p: &Properties) -> Option<u32> {
        let get = |attr: &str| p.get("style:graphic-properties", attr);
        match get("draw:fill") {
            Some("none") => None,
            Some("gradient") => {
                let start = get("draw:fill-gradient-name").and_then(|n| self.named.get(n)).and_then(|g| g.attr("draw:start-color")).and_then(rgb);
                start.or_else(|| get("draw:fill-color").and_then(rgb))
            }
            _ => get("draw:fill-color").and_then(rgb),
        }
    }

    /// The font, alignment and direction of a drawing's text: what its own style says, then its
    /// paragraph styles and that of the text.
    pub fn drawn_text(&self, graphic: Option<&str>, paragraphs: [Option<&str>; 2], span: Option<&str>) -> (Font, Option<String>, bool) {
        let mut chains = vec![("graphic", graphic)];
        chains.extend(paragraphs.map(|p| ("paragraph", p)));
        chains.push(("text", span));
        let mut font = Font { name: FONT.into(), size: FONT_SIZE, minor: false, ..Font::default() };
        let (mut align, mut rtl) = (None, false);
        for (family, name) in chains {
            let own = name.map(|n| self.odf.chain(family, n)).unwrap_or_default();
            // The defaults of paragraphs are those of cells and headers.
            let default = self.odf.default_style(family).filter(|_| family == "graphic");
            for s in default.into_iter().chain(own.into_iter().rev()) {
                font = self.font(&s.properties, font);
                if let Some(a) = s.properties.get(PARAGRAPH, "fo:text-align") {
                    align = Some(a.to_string());
                }
                if let Some(m) = s.properties.get(PARAGRAPH, "style:writing-mode") {
                    rtl = m.starts_with("rl");
                }
            }
        }
        (font, align, rtl)
    }

    /// The font a header or footer has where no style changes it: the Normal style's.
    pub fn normal_font(&self) -> &Font {
        &self.normal
    }

    /// The font a text style of `styles.xml` gives a header or footer, on top of `base`.
    pub fn page_font(&self, name: &str, base: Font) -> Font {
        self.pages.chain("text", name).into_iter().rev().fold(base, |f, s| self.font(&s.properties, f))
    }

    fn alignment(&self, p: &Properties, st: &mut Style) {
        let get = |attr: &str| p.get(CELL, attr);
        let paragraph = |attr: &str| p.get(PARAGRAPH, attr);
        let a = &mut st.align;
        // With `value-type` the alignment is the value's: numbers right, text left.
        if get("style:text-align-source") != Some("value-type") {
            a.h = match paragraph("fo:text-align") {
                Some("start" | "left") => HAlign::Left,
                Some("center") => HAlign::Center,
                Some("end" | "right") => HAlign::Right,
                Some("justify") if paragraph("css3t:text-justify") == Some("distribute") => HAlign::Distributed,
                Some("justify") => HAlign::Justify,
                _ => HAlign::General,
            };
        }
        if get("style:repeat-content") == Some("true") {
            a.h = HAlign::Fill;
        }
        a.v = match get("style:vertical-align") {
            Some("top") => VAlign::Top,
            Some("middle") => VAlign::Center,
            Some("justify") if get("loext:vertical-justify") == Some("distribute") => VAlign::Distributed,
            Some("justify") => VAlign::Justify,
            _ => VAlign::Bottom,
        };
        a.wrap = get("fo:wrap-option") == Some("wrap");
        a.shrink = get("style:shrink-to-fit") == Some("true");
        a.rotation = if get("style:direction") == Some("ttb") {
            255
        } else {
            let deg = get("style:rotation-angle").and_then(angle_deg).unwrap_or(0.0).rem_euclid(360.0);
            // Text upside down has no angle in the model: the nearest upright one.
            let deg = if deg > 270.0 {
                deg - 360.0
            } else if deg > 180.0 {
                -90.0
            } else {
                deg.min(90.0)
            };
            if deg == 270.0 { -90 } else { deg.round() as i16 }
        };
        a.reading_order = match get("style:writing-mode").or_else(|| paragraph("style:writing-mode")) {
            Some("rl-tb" | "rl") => Some(ReadingOrder::RightToLeft),
            Some("lr-tb" | "lr") => Some(ReadingOrder::LeftToRight),
            _ => None,
        };
        // An indent applies only where the text starts or ends at that side.
        if matches!(a.h, HAlign::Left | HAlign::Right | HAlign::Distributed)
            && let Some(pt) = paragraph("fo:margin-left").and_then(length_pt).filter(|pt| *pt > 0.0)
        {
            a.indent = indent(pt, &self.normal);
        }
    }

    /// The format code of the nearest style that states a data style. `None` is General.
    fn number_format(&self, name: &str) -> Option<String> {
        let chain = self.odf.chain("table-cell", name);
        let data = chain.iter().find_map(|s| s.data_style.as_deref()).or_else(|| self.odf.default_style("table-cell")?.data_style.as_deref())?;
        if let Some(code) = self.short_dates.get(data) {
            return Some(code.as_str().into());
        }
        let all = self.odf.data_styles();
        // TRUE and FALSE are what a truth value shows without a format.
        if all.kind(data) == Some(Kind::Boolean) {
            return None;
        }
        all.format_code(data).filter(|c| !c.is_empty() && c != "General")
    }
}

/// The first of a list of font families, without its quotes.
fn first_family(list: &str) -> String {
    let list = list.trim();
    let first = match list.chars().next() {
        Some(q @ ('\'' | '"')) => list.get(1..).and_then(|r| r.split(q).next()),
        _ => list.split([',', ';']).next(),
    };
    first.unwrap_or_default().trim().to_string()
}

/// An indent in points as levels. LibreOffice moves by 10 pt, and turns a level of an Excel file
/// into 5.3 spaces of its font.
fn indent(pt: f64, font: &Font) -> u8 {
    let tens = pt / 10.0;
    let levels = if (tens - tens.round()).abs() < 0.02 {
        tens
    } else {
        let em = match font.name.as_str() {
            "Calibri" | "Calibri Light" | "Carlito" => 1.2,
            "Verdana" | "DejaVu Sans" => 1.86,
            _ => 1.48,
        };
        pt / (em * f64::from(font.size))
    };
    levels.round().clamp(1.0, 250.0) as u8
}

/// A border by the widths LibreOffice gives Excel's lines: 0.06 pt hair, 0.74 thin, 1.76 medium,
/// 2.49 thick.
fn borders(p: &Properties) -> Borders {
    let get = |attr: &str| p.get(CELL, attr);
    let line = |b: Option<&str>| b.map(border).map_or(BorderLine::default(), |b| line_of(&b));
    let side = |attr: &str| line(get(attr).or_else(|| get("fo:border")));
    Borders {
        left: side("fo:border-left"),
        right: side("fo:border-right"),
        top: side("fo:border-top"),
        bottom: side("fo:border-bottom"),
        diag_down: line(get("style:diagonal-tl-br")),
        diag_up: line(get("style:diagonal-bl-tr")),
    }
}

fn line_of(b: &Border) -> BorderLine {
    if b.is_none() {
        return BorderLine::default();
    }
    let width = b.width.unwrap_or(0.75);
    let medium = width >= 1.4;
    let style = match b.style.as_str() {
        _ if width <= 0.0 => return BorderLine::default(),
        s if s.starts_with("double") => BorderStyle::Double,
        "dotted" => BorderStyle::Dotted,
        "dashed" | "fine-dashed" if medium => BorderStyle::MediumDashed,
        "dashed" | "fine-dashed" => BorderStyle::Dashed,
        "dash-dot" if medium => BorderStyle::MediumDashDot,
        "dash-dot" => BorderStyle::DashDot,
        "dash-dot-dot" if medium => BorderStyle::MediumDashDotDot,
        "dash-dot-dot" => BorderStyle::DashDotDot,
        _ if width < 0.4 => BorderStyle::Hair,
        _ if !medium => BorderStyle::Thin,
        _ if width < 2.2 => BorderStyle::Medium,
        _ => BorderStyle::Thick,
    };
    // Black is what a line without a colour shows.
    let color = b.color.filter(|c| *c != 0).map_or(Color::Auto, Color::Rgb);
    BorderLine { style, color }
}
