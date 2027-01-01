//! Shapes as the DrawingML an `.xlsx` has for them: their figure, their lines and fills, and their
//! text with the looks of each of its parts.

use std::fmt::Write as _;

use craft_odf::style::Properties;
use craft_odf::units::{length_pt, percent};
use craft_xml::El;
use gridcraft_model::{Color, Font, PreservedRel, Underline, VertAlign};

use super::chart;
use super::content::runs;
use super::style::Styles;
use crate::xml::{esc, esc_attr};

const GRAPHIC: &str = "style:graphic-properties";
const PARAGRAPH: &str = "style:paragraph-properties";
const EMU_PER_PT: f64 = 12_700.0;
/// Points of one figure.
const MAX_POINTS: usize = 100_000;
/// How dark a fill is for automatic text over it to be white, as in LibreOffice.
const DARK: u32 = 62;

/// A shape before it is placed: the size of its box in pixels, how far it is turned with the clock,
/// in degrees, whether it is mirrored across and down, and where its link leads.
pub(super) struct Frame<'a> {
    pub size: (f64, f64),
    pub turn: f64,
    pub flips: (bool, bool),
    pub link: Option<&'a str>,
}

/// The `xdr:sp` of a shape. `None` for a figure that can't be told.
pub(super) fn xml(e: &El, styles: &Styles, f: &Frame<'_>) -> Option<String> {
    let style = e.attr("draw:style-name");
    let p = styles.graphic(style);
    let text = written(e, styles, &p);
    let (geometry, text_box) = geometry(e, f, text.is_some())?;
    let straight = ["\"line\"", "straightConnector", "bentConnector", "curvedConnector"].iter().any(|kind| geometry.contains(kind));
    let letters = e.child("draw:enhanced-geometry").and_then(|g| g.attr("draw:type")).is_some_and(|t| t.starts_with("fontwork-"));
    let alt = ["svg:desc", "svg:title"].into_iter().filter_map(|n| e.child(n)).map(|t| t.text()).find(|t| !t.is_empty());
    let alt = alt.map(|t| format!(" descr=\"{}\"", esc_attr(&t))).unwrap_or_default();
    let link = f.link.map(|id| format!("<a:hlinkClick r:id=\"{id}\"/>")).unwrap_or_default();
    let mut s = format!(
        "<xdr:sp macro=\"\" textlink=\"\"><xdr:nvSpPr><xdr:cNvPr id=\"0\" name=\"{}\"{alt}>{link}</xdr:cNvPr><xdr:cNvSpPr{}/></xdr:nvSpPr><xdr:spPr>",
        esc_attr(e.attr("draw:name").filter(|n| !n.is_empty()).unwrap_or("Shape")),
        if text_box { " txBox=\"1\"" } else { "" },
    );
    let emu = |px: f64| (px.clamp(0.0, 1e7) * EMU_PER_PT * 0.75).round() as i64;
    let turns: String = turns(f.turn, f.flips).iter().map(|(name, value)| format!(" {name}=\"{value}\"")).collect();
    let _ = write!(s, "<a:xfrm{turns}><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm>{geometry}", emu(f.size.0), emu(f.size.1));
    s.push_str(&if straight || letters { "<a:noFill/>".into() } else { fill(&p, styles) });
    s.push_str(&if letters { "<a:ln><a:noFill/></a:ln>".into() } else { line(&p, styles, true) });
    s.push_str(&shadow(&p));
    s.push_str("</xdr:spPr>");
    match text {
        Some(text) => {
            let body = body(e, &p, styles, letters);
            let _ = write!(s, "<xdr:txBody><a:bodyPr{body}<a:lstStyle/>{text}</xdr:txBody>");
        }
        None if !straight => s.push_str("<xdr:txBody><a:bodyPr/><a:lstStyle/><a:p/></xdr:txBody>"),
        None => {}
    }
    s.push_str("</xdr:sp>");
    Some(s)
}

/// Whether a figure draws nothing and says nothing: LibreOffice keeps the ones it could not read so.
pub(super) fn is_blank(e: &El) -> bool {
    let path = e.child("draw:enhanced-geometry").filter(|g| g.attr("draw:type") == Some("ooxml-non-primitive"));
    path.is_some_and(|g| g.attr("draw:enhanced-path").is_none_or(|p| !p.contains(|c: char| c.is_ascii_digit() || c == '?')))
        && e.deep_text().trim().is_empty()
}

/// How an object is turned and flipped, as the attributes of an `a:xfrm`.
pub(super) fn turns(turn: f64, flips: (bool, bool)) -> Vec<(&'static str, String)> {
    let turn = (turn * 60_000.0).round().rem_euclid(21_600_000.0) as i64;
    let turn = (turn != 0).then(|| ("rot", turn.to_string()));
    turn.into_iter().chain([("flipH", flips.0), ("flipV", flips.1)].into_iter().filter(|(_, on)| *on).map(|(name, _)| (name, "1".into()))).collect()
}

fn fill(p: &Properties, styles: &Styles) -> String {
    let get = |name: &str| p.get(GRAPHIC, name);
    if get("draw:fill") == Some("gradient")
        && let Some(g) = get("draw:fill-gradient-name").and_then(|n| styles.named(n))
    {
        return chart::gradient(g);
    }
    styles.fill_color(p).map_or("<a:noFill/>".into(), |c| chart::solid(&format!("{c:06X}"), get("draw:opacity")))
}

/// An outline, `<a:ln>`. `shown` is whether there is one when the style does not say.
pub(super) fn line(p: &Properties, styles: &Styles, shown: bool) -> String {
    let get = |name: &str| p.get(GRAPHIC, name);
    match get("draw:stroke") {
        Some("none") => return "<a:ln><a:noFill/></a:ln>".into(),
        None if !shown => return String::new(),
        _ => {}
    }
    let color = chart::color(p, GRAPHIC, "svg:stroke-color");
    let mut s = format!(
        "<a:ln w=\"{}\">{}",
        chart::emu(get("svg:stroke-width").unwrap_or("0")),
        chart::solid(color.as_deref().unwrap_or("000000"), get("svg:stroke-opacity"))
    );
    if get("draw:stroke") == Some("dash") {
        let named = get("draw:stroke-dash").and_then(|n| styles.named(n));
        let _ = write!(s, "<a:prstDash val=\"{}\"/>", named.map_or("dash", chart::preset_dash));
    }
    for (tag, name) in [("headEnd", "draw:marker-start"), ("tailEnd", "draw:marker-end")] {
        let Some(marker) = get(name).filter(|m| !m.is_empty() && *m != "none") else { continue };
        if get(&format!("{name}-width")).and_then(length_pt) == Some(0.0) {
            continue;
        }
        let marker = marker.to_ascii_lowercase();
        let kinds = [("oval", "oval"), ("circle", "oval"), ("diamond", "diamond"), ("stealth", "stealth"), ("concave", "stealth"), ("open", "arrow")];
        let kind = kinds.iter().find(|(part, _)| marker.contains(part)).map_or("triangle", |(_, kind)| kind);
        let _ = write!(s, "<a:{tag} type=\"{kind}\"/>");
    }
    s + "</a:ln>"
}

fn shadow(p: &Properties) -> String {
    let get = |name: &str| p.get(GRAPHIC, name);
    if get("draw:shadow") != Some("visible") {
        return String::new();
    }
    let away = |name: &str| get(name).and_then(length_pt).unwrap_or(0.0);
    let (x, y) = (away("draw:shadow-offset-x"), away("draw:shadow-offset-y"));
    let color = chart::color(p, GRAPHIC, "draw:shadow-color");
    let blur = (away("loext:shadow-blur") * EMU_PER_PT).round().max(0.0) as i64;
    format!(
        "<a:effectLst><a:outerShdw blurRad=\"{blur}\" dist=\"{}\" dir=\"{}\" algn=\"tl\" rotWithShape=\"0\">{}</a:outerShdw></a:effectLst>",
        (x.hypot(y) * EMU_PER_PT).round() as i64,
        (y.atan2(x).to_degrees().rem_euclid(360.0) * 60_000.0).round() as i64,
        chart::solid(color.as_deref().unwrap_or("808080"), get("draw:shadow-opacity")).replace("<a:solidFill>", "").replace("</a:solidFill>", "")
    )
}

/// The attributes of `a:bodyPr` and what follows them, up to its end.
fn body(e: &El, p: &Properties, styles: &Styles, letters: bool) -> String {
    let get = |name: &str| p.get(GRAPHIC, name);
    let mut s = String::new();
    for (name, side) in [("lIns", "left"), ("tIns", "top"), ("rIns", "right"), ("bIns", "bottom")] {
        let inset = get(&format!("fo:padding-{side}")).or_else(|| get("fo:padding")).and_then(length_pt);
        if let Some(inset) = inset.filter(|v| v.is_finite()) {
            let _ = write!(s, " {name}=\"{}\"", (inset.clamp(0.0, 1e5) * EMU_PER_PT).round() as i64);
        }
    }
    if get("fo:wrap-option") == Some("no-wrap") {
        s.push_str(" wrap=\"none\"");
    }
    let turned = e.child("draw:enhanced-geometry").and_then(|g| g.attr("draw:text-rotate-angle")).and_then(|a| a.parse::<f64>().ok()).unwrap_or(0.0);
    let way = p.get(PARAGRAPH, "style:writing-mode").or_else(|| get("style:writing-mode"));
    let text = e.attr("draw:text-style-name").map(|n| styles.paragraph(n)).unwrap_or_default();
    let way = text.get(PARAGRAPH, "style:writing-mode").or(way);
    if turned.rem_euclid(360.0) == 90.0 || way == Some("bt-lr") {
        s.push_str(" vert=\"vert270\"");
    } else if turned.rem_euclid(360.0) == 270.0 || way.is_some_and(|w| w.starts_with("tb")) {
        s.push_str(" vert=\"vert\"");
    }
    s.push_str(match get("draw:textarea-vertical-align") {
        Some("middle") => " anchor=\"ctr\"",
        Some("bottom") => " anchor=\"b\"",
        _ => " anchor=\"t\"",
    });
    s + if letters { "><a:prstTxWarp prst=\"textNoShape\"><a:avLst/></a:prstTxWarp></a:bodyPr>" } else { "/>" }
}

/// The paragraphs of a shape. `None` when they say nothing.
fn written(e: &El, styles: &Styles, p: &Properties) -> Option<String> {
    // A text box of a frame holds its paragraphs.
    let paragraphs = paragraphs(e.child("draw:text-box").unwrap_or(e));
    if paragraphs.iter().all(|p| p.deep_text().trim().is_empty()) {
        return None;
    }
    let get = |name: &str| p.get(GRAPHIC, name);
    let centered = get("draw:textarea-horizontal-align") == Some("center") && get("fo:wrap-option") == Some("no-wrap");
    let dark = get("draw:fill") != Some("none")
        && styles.fill_color(p).is_some_and(|c| ((c >> 16 & 0xFF) * 77 + (c >> 8 & 0xFF) * 151 + (c & 0xFF) * 28) / 256 <= DARK);
    let mut s = String::new();
    for p in paragraphs {
        let names = [e.attr("draw:text-style-name"), p.attr("text:style-name")];
        let own = |span: Option<&str>| styles.drawn_text(e.attr("draw:style-name"), names, span);
        let (font, align, rtl) = own(None);
        let align = match align.as_deref() {
            Some("center") => "ctr",
            Some("end" | "right") => "r",
            Some("justify") => "just",
            _ if centered => "ctr",
            _ => "l",
        };
        let _ = write!(s, "<a:p><a:pPr algn=\"{align}\"");
        let look = p.attr("text:style-name").map(|n| styles.paragraph(n)).unwrap_or_default();
        let get = |name: &str| look.get(PARAGRAPH, name);
        let length = |name: &str| get(name).and_then(length_pt).filter(|v| v.is_finite() && *v != 0.0);
        for (name, side) in [("marL", "fo:margin-left"), ("marR", "fo:margin-right"), ("indent", "fo:text-indent")] {
            if let Some(v) = length(side) {
                let low = if name == "indent" { -4032.0 } else { 0.0 };
                let _ = write!(s, " {name}=\"{}\"", (v.clamp(low, 4032.0) * EMU_PER_PT).round() as i64);
            }
        }
        s.push_str(if rtl { " rtl=\"1\">" } else { ">" });
        if let Some(high) = get("fo:line-height").and_then(percent).filter(|h| (0.1..=10.0).contains(h) && *h != 1.0) {
            let _ = write!(s, "<a:lnSpc><a:spcPct val=\"{}\"/></a:lnSpc>", (high * 100_000.0).round() as i64);
        }
        for (tag, side) in [("spcBef", "fo:margin-top"), ("spcAft", "fo:margin-bottom")] {
            if let Some(v) = length(side).filter(|v| *v > 0.0) {
                let _ = write!(s, "<a:{tag}><a:spcPts val=\"{}\"/></a:{tag}>", (v.min(1584.0) * 100.0).round() as i64);
            }
        }
        s.push_str("</a:pPr>");
        // One with nothing may still say how tall it is.
        let empty = p.find_all("text:span").find_map(|s| s.attr("text:style-name"));
        let mut last = empty.map_or(font, |span| own(Some(span)).0);
        for (text, span) in runs(p) {
            last = own(span.as_deref()).0;
            let look = run("rPr", &last, dark);
            for (n, line) in text.split('\n').enumerate() {
                if n > 0 {
                    let _ = write!(s, "<a:br>{look}</a:br>");
                }
                if !line.is_empty() {
                    let _ = write!(s, "<a:r>{look}<a:t>{}</a:t></a:r>", esc(line));
                }
            }
        }
        // It gives an empty paragraph its height.
        let _ = write!(s, "{}</a:p>", run("endParaRPr", &last, dark));
    }
    Some(s)
}

fn run(tag: &str, font: &Font, dark: bool) -> String {
    let mut s = format!(
        "<a:{tag} lang=\"en-US\" sz=\"{}\" b=\"{}\" i=\"{}\"",
        (font.size.clamp(1.0, 4000.0) * 100.0).round() as i64,
        u8::from(font.bold),
        u8::from(font.italic)
    );
    s.push_str(match font.underline {
        Underline::None => "",
        Underline::Double | Underline::DoubleAccounting => " u=\"dbl\"",
        _ => " u=\"sng\"",
    });
    if font.strike {
        s.push_str(" strike=\"sngStrike\"");
    }
    s.push_str(match font.vert {
        VertAlign::Superscript => " baseline=\"30000\"",
        VertAlign::Subscript => " baseline=\"-25000\"",
        _ => "",
    });
    let rgb = match font.color {
        Color::Rgb(rgb) => rgb,
        _ if dark => 0xFF_FFFF,
        _ => 0,
    };
    let _ = write!(s, "><a:solidFill><a:srgbClr val=\"{rgb:06X}\"/></a:solidFill>");
    if !font.name.is_empty() {
        let name = esc_attr(&font.name);
        let _ = write!(s, "<a:latin typeface=\"{name}\"/><a:cs typeface=\"{name}\"/>");
    }
    let _ = write!(s, "</a:{tag}>");
    s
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

/// The figure of a shape, and whether it is a text box.
fn geometry(e: &El, f: &Frame<'_>, text: bool) -> Option<(String, bool)> {
    let preset = |name: &str, handles: &[(String, i64)]| {
        let handles: String = handles.iter().map(|(name, v)| format!("<a:gd name=\"{name}\" fmla=\"val {v}\"/>")).collect();
        format!("<a:prstGeom prst=\"{name}\"><a:avLst>{handles}</a:avLst></a:prstGeom>")
    };
    let plain = |name: &str| Some((preset(name, &[]), false));
    let boxed = || text.then(|| (preset("rect", &[]), false));
    match e.name.as_str() {
        "draw:line" | "draw:connector" => plain("line"),
        "draw:rect" => {
            let round = e.attr("draw:corner-radius").and_then(length_pt).filter(|r| *r > 0.0);
            let Some(round) = round else { return plain("rect") };
            let share = round / 0.75 / f.size.0.min(f.size.1).max(1.0);
            Some((preset("roundRect", &[("adj".into(), (share.min(0.5) * 100_000.0).round() as i64)]), false))
        }
        "draw:ellipse" | "draw:circle" if e.attr("draw:kind").is_none_or(|k| k == "full") => plain("ellipse"),
        "draw:frame" | "draw:caption" => Some((preset("rect", &[]), true)),
        "draw:polygon" | "draw:polyline" => {
            let points = e.attr("draw:points")?;
            let path = format!("M {}{}", points.replace(',', " "), if e.name == "draw:polygon" { " Z" } else { "" });
            drawn(&path, e.attr("svg:viewBox")).map(|g| (g, false)).or_else(boxed)
        }
        "draw:custom-shape" => {
            let g = e.child("draw:enhanced-geometry");
            let get = |name: &str| g.and_then(|g| g.attr(name));
            let figure = get("draw:type").unwrap_or("");
            let handles: Vec<f64> = get("draw:modifiers").unwrap_or("").split([' ', ',']).filter_map(|m| m.parse().ok()).collect();
            if let Some(kind) = figure.strip_prefix("ooxml-") {
                if kind == "non-primitive" {
                    return get("draw:enhanced-path").and_then(|p| drawn(p, get("svg:viewBox"))).map(|g| (g, false)).or_else(boxed);
                }
                // The others have the names and the handles of DrawingML.
                if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return boxed();
                }
                let single = handles.len() == 1;
                let name = |i: usize| if single { "adj".into() } else { format!("adj{}", i + 1) };
                let handles: Vec<(String, i64)> = handles.iter().enumerate().map(|(i, v)| (name(i), v.round() as i64)).collect();
                let named = e.attr("draw:name").unwrap_or("").to_ascii_lowercase();
                let text_box = kind == "rect" && (named.starts_with("textbox") || named.starts_with("text box"));
                return Some((preset(kind, &handles), text_box));
            }
            if let Some(kind) = figure.strip_prefix("mso-spt").and_then(|n| n.parse::<u16>().ok()) {
                let round = handles.first().filter(|_| kind == 2).map(|v| ("adj".into(), (v / 21_600.0 * 100_000.0).round() as i64));
                return Some((preset(crate::xls_shapes::preset(kind), round.as_slice()), kind == 202));
            }
            if figure == "round-rectangle" {
                let round = handles.first().map(|v| ("adj".into(), (v / 21_600.0 * 100_000.0).round() as i64));
                return Some((preset("roundRect", round.as_slice()), false));
            }
            match OWN.iter().find(|(name, _)| *name == figure) {
                Some((_, name)) => plain(name),
                None if figure.starts_with("fontwork-") => plain("rect"),
                None => get("draw:enhanced-path").and_then(|p| drawn(p, get("svg:viewBox"))).map(|g| (g, false)).or_else(boxed),
            }
        }
        _ => boxed(),
    }
}

/// The figures LibreOffice has names of its own for, and DrawingML's.
const OWN: &[(&str, &str)] = &[
    ("rectangle", "rect"),
    ("quadrat", "rect"),
    ("round-quadrat", "roundRect"),
    ("ellipse", "ellipse"),
    ("circle", "ellipse"),
    ("isosceles-triangle", "triangle"),
    ("right-triangle", "rtTriangle"),
    ("parallelogram", "parallelogram"),
    ("trapezoid", "trapezoid"),
    ("diamond", "diamond"),
    ("pentagon", "homePlate"),
    ("hexagon", "hexagon"),
    ("octagon", "octagon"),
    ("cross", "plus"),
    ("ring", "donut"),
    ("can", "can"),
    ("cube", "cube"),
    ("paper", "foldedCorner"),
    ("frame", "bevel"),
    ("smiley", "smileyFace"),
    ("sun", "sun"),
    ("moon", "moon"),
    ("heart", "heart"),
    ("lightning", "lightningBolt"),
    ("forbidden", "noSmoking"),
    ("left-bracket", "leftBracket"),
    ("right-bracket", "rightBracket"),
    ("left-brace", "leftBrace"),
    ("right-brace", "rightBrace"),
    ("bracket-pair", "bracketPair"),
    ("brace-pair", "bracePair"),
    ("right-arrow", "rightArrow"),
    ("left-arrow", "leftArrow"),
    ("up-arrow", "upArrow"),
    ("down-arrow", "downArrow"),
    ("left-right-arrow", "leftRightArrow"),
    ("up-down-arrow", "upDownArrow"),
    ("quad-arrow", "quadArrow"),
    ("notched-right-arrow", "notchedRightArrow"),
    ("pentagon-right", "homePlate"),
    ("chevron", "chevron"),
    ("star4", "star4"),
    ("star5", "star5"),
    ("star6", "star6"),
    ("star8", "star8"),
    ("star12", "star12"),
    ("star24", "star24"),
    ("bang", "irregularSeal1"),
    ("vertical-scroll", "verticalScroll"),
    ("horizontal-scroll", "horizontalScroll"),
    ("rectangular-callout", "wedgeRectCallout"),
    ("round-rectangular-callout", "wedgeRoundRectCallout"),
    ("round-callout", "wedgeEllipseCallout"),
    ("cloud-callout", "cloudCallout"),
    ("flowchart-process", "flowChartProcess"),
    ("flowchart-alternate-process", "flowChartAlternateProcess"),
    ("flowchart-decision", "flowChartDecision"),
    ("flowchart-data", "flowChartInputOutput"),
    ("flowchart-predefined-process", "flowChartPredefinedProcess"),
    ("flowchart-internal-storage", "flowChartInternalStorage"),
    ("flowchart-document", "flowChartDocument"),
    ("flowchart-multidocument", "flowChartMultidocument"),
    ("flowchart-terminator", "flowChartTerminator"),
    ("flowchart-preparation", "flowChartPreparation"),
    ("flowchart-manual-input", "flowChartManualInput"),
    ("flowchart-manual-operation", "flowChartManualOperation"),
    ("flowchart-connector", "flowChartConnector"),
    ("flowchart-off-page-connector", "flowChartOffpageConnector"),
    ("flowchart-card", "flowChartPunchedCard"),
    ("flowchart-punched-tape", "flowChartPunchedTape"),
    ("flowchart-summing-junction", "flowChartSummingJunction"),
    ("flowchart-or", "flowChartOr"),
    ("flowchart-collate", "flowChartCollate"),
    ("flowchart-sort", "flowChartSort"),
    ("flowchart-extract", "flowChartExtract"),
    ("flowchart-merge", "flowChartMerge"),
    ("flowchart-stored-data", "flowChartOnlineStorage"),
    ("flowchart-delay", "flowChartDelay"),
    ("flowchart-sequential-access", "flowChartMagneticTape"),
    ("flowchart-magnetic-disk", "flowChartMagneticDisk"),
    ("flowchart-direct-access-storage", "flowChartMagneticDrum"),
    ("flowchart-display", "flowChartDisplay"),
    ("line", "line"),
];

/// A figure drawn by hand (`M 0 0 L 10 5 C … Z N`), in points of `view`. `None` for one with
/// formulas or arcs.
fn drawn(path: &str, view: Option<&str>) -> Option<String> {
    let mut spaced = String::with_capacity(path.len() * 2);
    for c in path.chars() {
        let letter = c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E');
        if letter {
            spaced.push(' ');
        }
        spaced.push(if c == ',' { ' ' } else { c });
        if letter {
            spaced.push(' ');
        }
    }
    let view: Vec<f64> = view.unwrap_or("").split_whitespace().filter_map(|v| v.parse().ok()).collect();
    let (left, top, mut width, mut height) = match view.as_slice() {
        [l, t, w, h] => (*l, *t, *w, *h),
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    let (stated_w, stated_h) = (width > 0.0, height > 0.0);
    // Each path has its steps, and whether it is filled and outlined.
    let mut paths: Vec<(String, bool, bool)> = vec![];
    let mut now = (String::new(), true, true);
    let (mut command, mut closed, mut count) = (' ', false, 0);
    let mut numbers: Vec<(f64, Option<f64>)> = vec![];
    for word in spaced.split_whitespace() {
        if let Some(c) = word.chars().next().filter(char::is_ascii_alphabetic) {
            if !numbers.is_empty() {
                return None;
            }
            match c {
                'M' | 'L' | 'C' => command = c,
                'Z' => {
                    now.0.push_str("<a:close/>");
                    closed = true;
                }
                'F' => now.1 = false,
                'S' => now.2 = false,
                'N' => paths.push(std::mem::replace(&mut now, (String::new(), true, true))),
                _ => return None,
            }
            continue;
        }
        let v: f64 = word.parse().ok().filter(|v: &f64| v.is_finite() && v.abs() < 1e12)?;
        match numbers.last_mut() {
            Some((_, y @ None)) => *y = Some(v),
            _ => numbers.push((v, None)),
        }
        let needed = if command == 'C' { 3 } else { 1 };
        if numbers.len() < needed || numbers.last().is_some_and(|(_, y)| y.is_none()) {
            continue;
        }
        count += needed;
        if count > MAX_POINTS {
            return None;
        }
        let tag = match command {
            'M' => "moveTo",
            'L' => "lnTo",
            'C' => "cubicBezTo",
            _ => return None,
        };
        let _ = write!(now.0, "<a:{tag}>");
        for (x, y) in numbers.drain(..) {
            let (x, y) = (x - left, y.unwrap_or(0.0) - top);
            if !stated_w {
                width = width.max(x);
            }
            if !stated_h {
                height = height.max(y);
            }
            let _ = write!(now.0, "<a:pt x=\"{}\" y=\"{}\"/>", x.round() as i64, y.round() as i64);
        }
        let _ = write!(now.0, "</a:{tag}>");
        // Points after those of a move are joined by lines.
        if command == 'M' {
            command = 'L';
        }
    }
    if !now.0.is_empty() {
        paths.push(now);
    }
    paths.retain(|(steps, ..)| steps.contains("<a:lnTo>") || steps.contains("<a:cubicBezTo>"));
    if paths.is_empty() || !numbers.is_empty() {
        return None;
    }
    let size = format!("w=\"{}\" h=\"{}\"", width.round() as i64, height.round() as i64);
    let paths: String = paths
        .iter()
        .map(|(steps, filled, outlined)| {
            let fill = if *filled && (closed || steps.contains("<a:close/>")) { "" } else { " fill=\"none\"" };
            format!("<a:path {size}{fill}{}>{steps}</a:path>", if *outlined { "" } else { " stroke=\"0\"" })
        })
        .collect();
    Some(format!(
        "<a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l=\"0\" t=\"0\" r=\"r\" b=\"b\"/><a:pathLst>{paths}</a:pathLst></a:custGeom>"
    ))
}

/// What shows a picture otherwise than it is: brightness, contrast, grays and opacity, as children of `a:blip`.
pub(super) fn tones(p: &Properties) -> String {
    let share = |name: &str| p.get(GRAPHIC, name).and_then(percent).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(-1.0, 1.0);
    let mut s = String::new();
    if let Some(alpha) = p.get(GRAPHIC, "draw:image-opacity").and_then(percent).filter(|a| (0.0..1.0).contains(a)) {
        let _ = write!(s, "<a:alphaModFix amt=\"{}\"/>", (alpha * 100_000.0).round() as i64);
    }
    let (mut bright, mut contrast) = (share("draw:luminance"), share("draw:contrast"));
    match p.get(GRAPHIC, "draw:color-mode") {
        Some("greyscale") => s.push_str("<a:grayscl/>"),
        Some("mono") => s.push_str("<a:biLevel thresh=\"50000\"/>"),
        Some("watermark") => (bright, contrast) = (0.7, -0.7),
        _ => {}
    }
    if bright != 0.0 || contrast != 0.0 {
        let _ = write!(s, "<a:lum bright=\"{}\" contrast=\"{}\"/>", (bright * 100_000.0).round() as i64, (contrast * 100_000.0).round() as i64);
    }
    s
}

/// What is cut from the left, top, right and bottom of a picture, in thousandths of a percent:
/// `rect(top, right, bottom, left)` gives lengths of the picture at its own size.
pub(super) fn crop(p: &Properties, data: &[u8]) -> [i64; 4] {
    let cut = || {
        let list = p.get(GRAPHIC, "fo:clip")?.trim().strip_prefix("rect(")?.strip_suffix(')')?;
        let sides: Vec<f64> =
            list.split([',', ' ']).filter(|s| !s.is_empty()).map(|s| length_pt(s).filter(|v| v.is_finite()).unwrap_or(0.0)).collect();
        let [top, right, bottom, left] = sides.try_into().ok()?;
        if [top, right, bottom, left] == [0.0; 4] {
            return None;
        }
        let (width, height) = natural_size(data).filter(|(w, h)| *w > 0.0 && *h > 0.0)?;
        let share = |v: f64, of: f64| (v / of * 100_000.0).round().clamp(-1e6, 1e6) as i64;
        Some([share(left, width), share(top, height), share(right, width), share(bottom, height)])
    };
    cut().unwrap_or_default()
}

/// A picture's own size in points: its pixels at the resolution it states, or at the screen's.
fn natural_size(data: &[u8]) -> Option<(f64, f64)> {
    let be16 = |at: usize| Some(f64::from(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    let be32 = |at: usize| Some(f64::from(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?)));
    let le16 = |at: usize| Some(f64::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    let le32 = |at: usize| Some(f64::from(i32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?)));
    let points = |(w, h): (f64, f64), (x, y): (f64, f64)| (w * 72.0 / if x > 1.0 { x } else { 96.0 }, h * 72.0 / if y > 1.0 { y } else { 96.0 });
    if data.starts_with(b"\x89PNG") {
        let size = (be32(16)?, be32(20)?);
        let mut at = 8;
        let mut dots = (0.0, 0.0);
        while let Some(len) = be32(at) {
            match data.get(at + 4..at + 8)? {
                b"pHYs" if data.get(at + 16) == Some(&1) => dots = (be32(at + 8)? * 0.0254, be32(at + 12)? * 0.0254),
                b"IDAT" => break,
                _ => {}
            }
            at = at.checked_add(len as usize + 12)?;
        }
        return Some(points(size, dots));
    }
    if data.starts_with(&[0xFF, 0xD8]) {
        let (mut at, mut dots) = (2, (0.0, 0.0));
        while let Some([0xFF, marker]) = data.get(at..at + 2) {
            let len = be16(at + 2)? as usize;
            match *marker {
                0xE0 if data.get(at + 4..at + 9) == Some(b"JFIF\0") => {
                    let unit = match data.get(at + 11) {
                        Some(1) => 1.0,
                        Some(2) => 2.54,
                        _ => 0.0,
                    };
                    dots = (be16(at + 12)? * unit, be16(at + 14)? * unit);
                }
                0xC4 | 0xC8 | 0xCC => {}
                0xC0..=0xCF => return Some(points((be16(at + 7)?, be16(at + 5)?), dots)),
                _ => {}
            }
            at += len + 2;
        }
        return None;
    }
    if data.starts_with(b"GIF8") {
        return Some(points((le16(6)?, le16(8)?), (0.0, 0.0)));
    }
    if data.starts_with(b"BM") {
        return Some(points((le32(18)?, le32(22)?.abs()), (le32(38)? * 0.0254, le32(42)? * 0.0254)));
    }
    if data.starts_with(&[1, 0, 0, 0]) && data.get(40..44) == Some(b" EMF") {
        let point = 72.0 / 2540.0;
        return Some(((le32(32)? - le32(24)?) * point, (le32(36)? - le32(28)?) * point));
    }
    if data.starts_with(&[0xD7, 0xCD, 0xC6, 0x9A]) {
        let side = |at: usize| Some(f64::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?) as i16));
        let inch = le16(14)?.max(1.0);
        return Some(((side(10)? - side(6)?) * 72.0 / inch, (side(12)? - side(8)?) * 72.0 / inch));
    }
    None
}

/// A link of a drawing.
pub(super) fn link(target: &str, external: bool) -> PreservedRel {
    PreservedRel {
        id: "rId1".into(),
        rel_type: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink".into(),
        target: if external { target.into() } else { format!("#{target}") },
        external,
    }
}
