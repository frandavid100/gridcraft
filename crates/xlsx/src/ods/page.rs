//! How a sheet is printed: its print range and repeated rows, and the page, header and footer of
//! its table style's master page.

use craft_odf::style::PageLayout;
use craft_odf::units::{length_pt, percent};
use craft_xml::{El, Node};
use gridcraft_core::RangeRef;
use gridcraft_model::{Color, Font, NotePrintMode, Orientation, PageOrder, PrintSettings, Sheet, Underline, VertAlign};

use super::style::Styles;
use super::{address_list, area};
use crate::{LeftOut, ReadReport};

/// Excel's limit for a header or footer.
const MAX_HEADER: usize = 255;
const DEFAULT_MARGIN: f32 = 0.3;

/// Reads the print settings of a sheet from its table element's attributes.
pub(super) fn read(attrs: &[(String, String)], styles: &Styles, sheet: &mut Sheet, report: &mut ReadReport) {
    let get = |name: &str| attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let ranges: Vec<RangeRef> =
        get("table:print-ranges").map(address_list).unwrap_or_default().into_iter().filter_map(area).map(|(_, r)| r).collect();
    sheet.print.print_area = ranges.first().copied();
    if ranges.len() > 1 {
        report.leave(LeftOut::PrintRanges, ranges.len() as u32 - 1);
    }
    sheet.print.excluded = get("table:print") == Some("false");
    let Some((master, layout)) = get("table:style-name").and_then(|n| styles.page(n)) else { return };
    if let Some(page) = &layout.page {
        setup(page, &mut sheet.print);
    }
    headers(master, layout, styles, &mut sheet.print);
}

/// The paper, margins, scale and order of `style:page-layout-properties`.
fn setup(page: &El, p: &mut PrintSettings) {
    let pt = |name: &str| page.attr(name).and_then(length_pt).filter(|v| (0.0..=3600.0).contains(v));
    let (width, height) = (pt("fo:page-width"), pt("fo:page-height"));
    let landscape = match page.attr("style:print-orientation") {
        Some(o) => o == "landscape",
        None => width > height,
    };
    if landscape {
        p.orientation = Orientation::Landscape;
    }
    if let Some(paper) = width.zip(height).and_then(|(w, h)| gridcraft_model::paper::for_size(w as f32, h as f32)) {
        p.paper = paper.into();
    }
    let margin = |name: &str| pt(name).or_else(|| pt("fo:margin")).map(|v| (v / 72.0) as f32);
    for (i, name) in ["fo:margin-left", "fo:margin-right", "fo:margin-top", "fo:margin-bottom"].into_iter().enumerate() {
        if let (Some(slot), Some(v)) = (p.margins.get_mut(i), margin(name)) {
            *slot = v;
        }
    }
    if let Some(scale) = page.attr("style:scale-to").and_then(percent) {
        p.scale = (scale * 100.0).round().clamp(10.0, 400.0) as u16;
    }
    let pages = |name: &str| page.attr(name).and_then(|n| n.trim().parse::<u16>().ok()).map(|n| n.min(32767));
    // Without a limit in one direction there are as many pages as it takes.
    p.fit_to = match (pages("style:scale-to-X"), pages("style:scale-to-Y"), pages("style:scale-to-pages")) {
        (None, None, None | Some(0)) | (Some(0), Some(0), _) => None,
        (None, None, Some(n)) => Some((1, n)),
        (x, y, _) => Some((x.unwrap_or(0), y.unwrap_or(0))),
    };
    if page.attr("style:print-page-order") == Some("ltr") {
        p.page_order = PageOrder::OverThenDown;
    }
    p.first_page_number = page.attr("style:first-page-number").and_then(|n| n.parse().ok());
    let centering = page.attr("style:table-centering").unwrap_or_default();
    p.center_h = matches!(centering, "horizontal" | "both");
    p.center_v = matches!(centering, "vertical" | "both");
    for what in page.attr("style:print").unwrap_or_default().split_whitespace() {
        match what {
            "grid" => p.gridlines = true,
            "headers" => p.headings = true,
            "annotations" => p.note_print_mode = Some(NotePrintMode::AtEnd),
            _ => {}
        }
    }
}

/// The headers and footers of a master page. The page's margin is where one starts; the sheet
/// begins below it.
fn headers(master: &El, layout: &PageLayout, styles: &Styles, p: &mut PrintSettings) {
    let shown = |name: &str| master.child(name).filter(|h| h.attr("style:display") != Some("false"));
    for (i, (name, style)) in [("style:header", &layout.header), ("style:footer", &layout.footer)].into_iter().enumerate() {
        let Some(all) = shown(name) else { continue };
        let even = shown(if i == 0 { "style:header-left" } else { "style:footer-left" });
        let first = shown(if i == 0 { "style:header-first" } else { "style:footer-first" });
        let texts = [Some(all), even, first].map(|e| e.map(|e| codes(e, styles)));
        let height = |attr: &str| style.as_ref().and_then(|s| s.attr(attr)).and_then(length_pt).unwrap_or(0.0).clamp(0.0, 1440.0);
        // It has the space between them in it.
        let size = height("svg:height").max(height("fo:min-height"));
        let [.., top, bottom, header, footer] = &mut p.margins;
        let (body, own) = if i == 0 { (top, header) } else { (bottom, footer) };
        *own = *body;
        *body += (size / 72.0) as f32;
        if texts.iter().flatten().all(String::is_empty) {
            *own = own.min(DEFAULT_MARGIN);
            continue;
        }
        let [all, even, first] = texts;
        if i == 0 {
            p.header = all.unwrap_or_default();
        } else {
            p.footer = all.unwrap_or_default();
        }
        if let Some(even) = even {
            p.different_odd_even = true;
            *(if i == 0 { &mut p.even_header } else { &mut p.even_footer }) = even;
        }
        if let Some(first) = first {
            p.different_first = true;
            *(if i == 0 { &mut p.first_header } else { &mut p.first_footer }) = first;
        }
    }
    same_elsewhere(p, shown);
}

/// Different headers on even or first pages are one setting with different footers.
fn same_elsewhere<'a>(p: &mut PrintSettings, shown: impl Fn(&str) -> Option<&'a El>) {
    // What does not change says the same on both.
    if p.different_odd_even {
        if shown("style:header-left").is_none() {
            p.even_header = p.header.clone();
        }
        if shown("style:footer-left").is_none() {
            p.even_footer = p.footer.clone();
        }
    }
    if p.different_first {
        if shown("style:header-first").is_none() {
            p.first_header = p.header.clone();
        }
        if shown("style:footer-first").is_none() {
            p.first_footer = p.footer.clone();
        }
    }
}

/// A header or footer in Excel's codes (`&LPage &P&R&D`).
fn codes(e: &El, styles: &Styles) -> String {
    let mut out = String::new();
    let mut any = false;
    for (name, code) in [("style:region-left", "&L"), ("style:region-center", "&C"), ("style:region-right", "&R")] {
        if let Some(region) = e.child(name) {
            any = true;
            section(region, code, styles, &mut out);
        }
    }
    if !any {
        section(e, "&C", styles, &mut out);
    }
    out.chars().take(MAX_HEADER).collect()
}

fn section(e: &El, code: &str, styles: &Styles, out: &mut String) {
    let mut w = Codes { out: String::new(), font: styles.normal_font().clone(), styles };
    for (i, p) in e.children("text:p").enumerate() {
        if i > 0 {
            w.out.push('\n');
        }
        let font = styles.normal_font().clone();
        w.inline(p, &font);
    }
    if !w.out.trim().is_empty() {
        out.push_str(code);
        out.push_str(&w.out);
    }
}

struct Codes<'a> {
    out: String,
    /// The font of what was written last.
    font: Font,
    styles: &'a Styles,
}

impl Codes<'_> {
    fn inline(&mut self, e: &El, font: &Font) {
        for n in &e.children {
            match n {
                Node::Text(t) | Node::CData(t) => self.text(t, font),
                Node::El(e) => match e.name.as_str() {
                    "text:span" => {
                        let own = e.attr("text:style-name").map(|n| self.styles.page_font(n, font.clone()));
                        self.inline(e, own.as_ref().unwrap_or(font));
                    }
                    "text:page-number" => self.code("&P", font),
                    "text:page-count" => self.code("&N", font),
                    "text:date" => self.code("&D", font),
                    "text:time" => self.code("&T", font),
                    "text:sheet-name" => self.code("&A", font),
                    "text:file-name" => {
                        let code = match e.attr("text:display") {
                            Some("path") => "&Z",
                            Some("name" | "name-and-extension") => "&F",
                            _ => "&Z&F",
                        };
                        self.code(code, font);
                    }
                    "text:s" => self.text(&" ".repeat(e.attr_u32("text:c").unwrap_or(1).min(MAX_HEADER as u32) as usize), font),
                    "text:tab" => self.text("\t", font),
                    "text:line-break" => self.text("\n", font),
                    _ => self.inline(e, font),
                },
                _ => {}
            }
        }
    }

    fn text(&mut self, t: &str, font: &Font) {
        if t.is_empty() {
            return;
        }
        let sized = self.change(font);
        // Digits after a size would be read as part of it.
        if sized && t.starts_with(|c: char| c.is_ascii_digit()) {
            self.out.push(' ');
        }
        self.out.push_str(&t.replace('&', "&&"));
    }

    fn code(&mut self, code: &str, font: &Font) {
        self.change(font);
        self.out.push_str(code);
    }

    /// Writes what sets `font`. True when the last code is a size.
    fn change(&mut self, font: &Font) -> bool {
        let was = std::mem::replace(&mut self.font, font.clone());
        if (&was.name, was.bold, was.italic) != (&font.name, font.bold, font.italic) {
            let face = match (font.bold, font.italic) {
                (true, true) => "Bold Italic",
                (true, false) => "Bold",
                (false, true) => "Italic",
                (false, false) => "Regular",
            };
            self.out.push_str(&format!("&\"{},{face}\"", font.name.replace(['"', ','], "")));
        }
        for (code, before, after) in [
            ("&U", was.underline == Underline::Single, font.underline == Underline::Single),
            ("&E", was.underline == Underline::Double, font.underline == Underline::Double),
            ("&S", was.strike, font.strike),
            ("&X", was.vert == VertAlign::Superscript, font.vert == VertAlign::Superscript),
            ("&Y", was.vert == VertAlign::Subscript, font.vert == VertAlign::Subscript),
        ] {
            if before != after {
                self.out.push_str(code);
            }
        }
        if was.color != font.color {
            let rgb = if let Color::Rgb(c) = font.color { c & 0xFF_FFFF } else { 0 };
            self.out.push_str(&format!("&K{rgb:06X}"));
        }
        let sized = was.size != font.size;
        if sized {
            self.out.push_str(&format!("&{}", font.size.round()));
        }
        sized
    }
}
