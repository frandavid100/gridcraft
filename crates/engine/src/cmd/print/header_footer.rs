use super::draw::rgb_of;
use super::layout::SheetLayout;
use super::objects::{PicCache, PicKey, draw_image};
use super::text::RunLook;
use super::{Color, Page, StyleId, Underline, Value, Workbook};
use gridcraft_model::VertAlign;

/// Side margin of headers and footers, in points, when Align with Page Margins is off.
pub(super) const HF_FIXED_SIDE_MARGIN: f32 = 0.7 * 72.0;

// ---------------------------------------------------------------- header / footer

/// Values for header/footer codes.
#[derive(Clone, Debug, Default)]
pub struct HfContext {
    pub page: usize,
    pub pages: usize,
    pub sheet: String,
    pub file: String,
    pub path: String,
    pub date: String,
    pub time: String,
}

/// Today's date and the current time as headers and footers show them (`&D`, `&T`).
pub fn hf_date_time(wb: &Workbook) -> (String, String) {
    let now = gridcraft_core::date::serial_in_system(wb.date_system, gridcraft_calc::now_serial());
    let date = crate::display::format(&Value::Number(now.floor()), "m/d/yyyy", wb).text;
    let time = crate::display::format(&Value::Number(now), "h:mm AM/PM", wb).text;
    (date, time)
}

/// Header/footer codes and the field names the Page Layout view shows for them while editing.
pub const HF_FIELDS: [(char, &str); 8] = [
    ('P', "&[Page]"),
    ('N', "&[Pages]"),
    ('D', "&[Date]"),
    ('T', "&[Time]"),
    ('Z', "&[Path]"),
    ('F', "&[File]"),
    ('A', "&[Tab]"),
    ('G', "&[Picture]"),
];

/// Splits a header/footer string into its raw left, centre and right sections (codes kept).
/// Text before the first `&L`/`&C`/`&R` belongs to the centre, as when printing.
pub fn split_header_footer(spec: &str) -> [String; 3] {
    let mut out: [String; 3] = Default::default();
    let mut cur = 1usize;
    let chars: Vec<char> = spec.chars().take(10_000).collect();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        let sec = cur.min(2);
        match (c, next) {
            ('&', Some('L' | 'l')) => cur = 0,
            ('&', Some('C' | 'c')) => cur = 1,
            ('&', Some('R' | 'r')) => cur = 2,
            ('&', Some('"')) => {
                // &"Font,Style" is kept whole.
                let end = chars[i + 2..].iter().position(|ch| *ch == '"').map_or(chars.len(), |p| i + 3 + p);
                out[sec].extend(&chars[i..end.min(chars.len())]);
                i = end;
                continue;
            }
            ('&', Some(n)) => {
                out[sec].push('&');
                out[sec].push(n);
            }
            ('&', None) => {}
            (ch, _) => {
                out[sec].push(ch);
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    out
}

/// Joins raw left, centre and right sections into one header/footer string.
pub fn join_header_footer(sections: &[String; 3]) -> String {
    let mut s = String::new();
    for (code, text) in ["&L", "&C", "&R"].iter().zip(sections) {
        if !text.is_empty() {
            s.push_str(code);
            s.push_str(text);
        }
    }
    s
}

/// A raw section as the user edits it: `&P` shows as `&[Page]`, `&N` as `&[Pages]`, and so on.
pub fn codes_to_fields(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        // A dangling `&` at the end is dropped (printing ignores it too).
        if let Some(n) = it.next() {
            match HF_FIELDS.iter().find(|(code, _)| *code == n.to_ascii_uppercase()) {
                Some((_, field)) => out.push_str(field),
                None => {
                    out.push('&');
                    out.push(n);
                }
            }
        }
    }
    out
}

/// The inverse of [`codes_to_fields`]: field names become codes again; a dangling `&` at the end
/// becomes a literal ampersand so it can't swallow the next section's code.
pub fn fields_to_codes(text: &str) -> String {
    let chars: Vec<char> = text.chars().take(10_000).collect();
    let mut out = String::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c != '&' {
            out.push(c);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'&') {
            out.push_str("&&");
            i += 2;
            continue;
        }
        let rest: String = chars[i..].iter().take(12).collect();
        if let Some((code, field)) = HF_FIELDS.iter().find(|(_, f)| rest.starts_with(f)) {
            out.push('&');
            out.push(*code);
            i += field.chars().count();
            continue;
        }
        if i + 1 == chars.len() {
            out.push_str("&&");
        } else {
            out.push('&');
        }
        i += 1;
    }
    out
}

/// How a stretch of a header or footer looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HfLook {
    /// The font `&"Name,Style"` names; `None` for the Normal font.
    pub font: Option<String>,
    pub size: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    /// `&U`, or `&E` for a double line.
    pub underline: Underline,
    pub strike: bool,
    pub vert: VertAlign,
    pub color: Color,
}

impl HfLook {
    /// Takes `&"Name,Style"`; a `-` for the name keeps the Normal font.
    fn set_font(&mut self, spec: &str) {
        let (name, style) = spec.split_once(',').unwrap_or((spec, ""));
        self.font = Some(name.trim()).filter(|name| !matches!(*name, "" | "-" | "+")).map(str::to_string);
        let style = style.to_ascii_lowercase();
        self.bold = style.contains("bold");
        self.italic = style.contains("italic") || style.contains("oblique");
    }

    /// Takes the six characters of `&K`: `RRGGBB`, or a theme colour and its tint in hundredths (`01+049`).
    fn set_color(&mut self, code: &str) {
        self.color = match code.split_once(['+', '-']) {
            Some((theme, tint)) => match (theme.parse(), tint.parse::<i16>()) {
                (Ok(theme), Ok(tint)) => Color::Theme(theme, tint.min(100) * if code.contains('-') { -10 } else { 10 }),
                _ => Color::Auto,
            },
            None => Color::from_hex(code).unwrap_or_default(),
        };
    }
}

/// One header/footer section: its text and whether `&B` made it bold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HfSection {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub size: Option<f32>,
    /// Where `&G` puts the section's picture: the byte of `text` it goes before.
    pub picture: Option<usize>,
    /// The looks of the text, each from the byte it starts at. Without any, all of it is plain.
    pub looks: Vec<(usize, HfLook)>,
}

impl HfSection {
    /// The look of the text added from here on.
    fn look(&mut self) -> &mut HfLook {
        let at = self.text.len();
        if self.looks.last().is_none_or(|(from, _)| *from != at) {
            let look = self.looks.last().map(|(_, look)| look.clone()).unwrap_or_default();
            self.looks.push((at, look));
        }
        let last = self.looks.len() - 1;
        &mut self.looks[last].1
    }

    /// `text[from..to]` cut where its look changes.
    fn pieces(&self, from: usize, to: usize) -> Vec<(&str, HfLook)> {
        let mut out = Vec::new();
        let mut at = from;
        while at < to {
            let next = self.looks.iter().map(|(start, _)| *start).find(|start| *start > at).unwrap_or(to).min(to);
            let look = self.looks.iter().rev().find(|(start, _)| *start <= at).map(|(_, look)| look.clone()).unwrap_or_default();
            out.push((self.text.get(at..next).unwrap_or_default(), look));
            at = next;
        }
        out
    }
}

/// Most bytes one section's expanded text may hold. A code like `&A` adds the whole sheet name
/// (or file path) each time it appears, and a JSON workbook's names have no length limit.
const MAX_SECTION_BYTES: usize = 64 * 1024;

/// Appends `s` unless the section would pass [`MAX_SECTION_BYTES`]; what doesn't fit is left out.
fn push_field(text: &mut String, s: &str) {
    if text.len().saturating_add(s.len()) <= MAX_SECTION_BYTES {
        text.push_str(s);
    }
}

/// Expands a header/footer string into its left, centre and right sections.
pub fn expand_header_footer(spec: &str, cx: &HfContext) -> [HfSection; 3] {
    let mut out: [HfSection; 3] = Default::default();
    let mut cur = 1usize;
    let chars: Vec<char> = spec.chars().take(10_000).collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '&' {
            if let Some(s) = out.get_mut(cur) {
                s.text.push(c);
            }
            i += 1;
            continue;
        }
        let Some(&code) = chars.get(i + 1) else { break };
        i += 2;
        let sec = &mut out[cur.min(2)];
        match code {
            'L' | 'l' => cur = 0,
            'C' | 'c' => cur = 1,
            'R' | 'r' => cur = 2,
            'P' | 'p' => {
                // &P, &P+n, &P-n
                let mut n = cx.page as i64;
                if let Some(&sign) = chars.get(i)
                    && (sign == '+' || sign == '-')
                {
                    let digits: String = chars[i + 1..].iter().take_while(|d| d.is_ascii_digit()).take(6).collect();
                    if let Ok(d) = digits.parse::<i64>() {
                        n = if sign == '+' { n + d } else { n - d };
                        i += 1 + digits.len();
                    }
                }
                push_field(&mut sec.text, &n.to_string());
            }
            'N' | 'n' => push_field(&mut sec.text, &cx.pages.to_string()),
            'D' | 'd' => push_field(&mut sec.text, &cx.date),
            'T' | 't' => push_field(&mut sec.text, &cx.time),
            'A' | 'a' => push_field(&mut sec.text, &cx.sheet),
            'F' | 'f' => push_field(&mut sec.text, &cx.file),
            'Z' | 'z' => push_field(&mut sec.text, &cx.path),
            '&' => sec.text.push('&'),
            'B' | 'b' => {
                sec.bold = !sec.bold;
                let look = sec.look();
                look.bold = !look.bold;
            }
            'I' | 'i' => {
                sec.italic = !sec.italic;
                let look = sec.look();
                look.italic = !look.italic;
            }
            'U' | 'u' | 'E' | 'e' => {
                let kind = if matches!(code, 'U' | 'u') { Underline::Single } else { Underline::Double };
                let look = sec.look();
                look.underline = if look.underline == kind { Underline::None } else { kind };
            }
            'S' | 's' => {
                let look = sec.look();
                look.strike = !look.strike;
            }
            'X' | 'x' | 'Y' | 'y' => {
                let kind = if matches!(code, 'X' | 'x') { VertAlign::Superscript } else { VertAlign::Subscript };
                let look = sec.look();
                look.vert = if look.vert == kind { VertAlign::Baseline } else { kind };
            }
            '"' => {
                // &"Font,Style"
                let rest: String = chars[i..].iter().take_while(|c| **c != '"').collect();
                let lower = rest.to_ascii_lowercase();
                if lower.contains("bold") {
                    sec.bold = true;
                }
                if lower.contains("italic") || lower.contains("oblique") {
                    sec.italic = true;
                }
                sec.look().set_font(&rest);
                i += rest.chars().count() + 1;
            }
            d if d.is_ascii_digit() => {
                let digits: String = std::iter::once(d).chain(chars[i..].iter().copied().take_while(char::is_ascii_digit)).take(3).collect();
                i += digits.len() - 1;
                if let Ok(v) = digits.parse::<f32>() {
                    sec.size = Some(v.clamp(1.0, 409.0));
                    sec.look().size = sec.size;
                }
            }
            'G' | 'g' => sec.picture = Some(sec.text.len()),
            'K' | 'k' => {
                let end = (i + 6).min(chars.len());
                sec.look().set_color(&chars[i..end].iter().collect::<String>());
                i = end;
            }
            _ => {}
        }
    }
    out
}

/// Points of the largest letters of a line of a header; those of the Normal font on an empty one.
fn tallest(pieces: &[(&str, HfLook)], normal: f32) -> f32 {
    pieces.iter().map(|(_, look)| look.size.unwrap_or(normal).clamp(1.0, 72.0)).reduce(f32::max).unwrap_or(normal)
}

fn run_look(look: &HfLook, normal: &gridcraft_model::Font, wb: &Workbook, scale: f32) -> RunLook {
    let font = gridcraft_model::Font {
        name: look.font.clone().unwrap_or_else(|| normal.name.clone()),
        size: look.size.unwrap_or(normal.size).clamp(1.0, 72.0),
        bold: look.bold,
        italic: look.italic,
        underline: look.underline,
        strike: look.strike,
        vert: look.vert,
        ..Default::default()
    };
    RunLook::new(&font, rgb_of(look.color, wb).unwrap_or([0, 0, 0]), scale)
}

/// Draws the headers and footers of a page. `pictures` are those of the sheet.
pub(super) fn draw_header_footer(
    pg: &mut Page,
    wb: &Workbook,
    lay: &SheetLayout,
    which: gridcraft_model::HfPage,
    cx: &HfContext,
    pictures: &[gridcraft_xlsx::HeaderPicture],
    pics: &mut PicCache,
) {
    let [_, _, _, _, hm, fm] = lay.margins;
    let (l, r) = lay.hf_sides();
    let text_scale = lay.hf_text_scale();
    let normal = &wb.styles.get(StyleId::DEFAULT).font;
    let pw = lay.page_w;
    let ph = lay.page_h;
    for (spec, footer) in [(lay.settings.hf(which, false), false), (lay.settings.hf(which, true), true)] {
        if spec.is_empty() {
            continue;
        }
        let secs = expand_header_footer(spec, cx);
        for (i, sec) in secs.iter().enumerate() {
            let own = |p: &&gridcraft_xlsx::HeaderPicture| p.footer == footer && p.section == i && p.page == which;
            let picture = sec.picture.filter(|_| !lay.settings.draft).and_then(|at| {
                let (index, p) = pictures.iter().enumerate().find(|(_, p)| own(p))?;
                Some((at, index, p, p.width * text_scale, p.height * text_scale))
            });
            if sec.text.trim().is_empty() && picture.is_none() {
                continue;
            }
            // Each line with the byte it starts at; the one with the picture is as tall as it.
            let mut start = 0;
            let lines: Vec<(usize, &str)> = sec
                .text
                .split('\n')
                .map(|line| {
                    let from = start;
                    start += line.len() + 1;
                    (from, line)
                })
                .take(20)
                .collect();
            let of_line = |from: usize, line: &str| picture.filter(|(at, ..)| (from..=from + line.len()).contains(at));
            let sizes: Vec<f32> = lines.iter().map(|(from, line)| tallest(&sec.pieces(*from, from + line.len()), normal.size) * text_scale).collect();
            let heights: Vec<f32> = lines
                .iter()
                .zip(&sizes)
                .map(|((from, line), size)| of_line(*from, line).map_or(size * 1.2, |(.., height)| height.max(size * 1.2)))
                .collect();
            let mut top = if footer { ph - fm - heights.iter().sum::<f32>() } else { hm };
            for (((from, line), height), size) in lines.iter().zip(&heights).zip(&sizes) {
                let picture = of_line(*from, line);
                let split = picture.map_or(*from, |(at, ..)| at);
                let looks = |a: usize, b: usize| -> Vec<(String, RunLook)> {
                    sec.pieces(a, b).into_iter().map(|(text, look)| (text.to_string(), run_look(&look, normal, wb, text_scale))).collect()
                };
                let (before, after) = (looks(*from, split), looks(split, from + line.len()));
                let width = |pieces: &[(String, RunLook)]| pieces.iter().map(|(text, look)| look.width(text)).sum::<f32>();
                let (before_w, wide) = (width(&before), picture.map_or(0.0, |(.., w, _)| w));
                let lw = before_w + wide + width(&after);
                let x = match i {
                    0 => l,
                    1 => (pw - lw) / 2.0,
                    _ => pw - r - lw,
                };
                // Text stands on the bottom of the line when it is next to a picture.
                let y = if footer || picture.is_some() { top + height - size * 0.22 } else { top + size * 0.8 };
                if let Some((_, index, p, w, h)) = picture {
                    let at = (x + before_w, top + height - h, w, h);
                    draw_image(pg, PicKey::Header(lay.sheet, index), &p.image, 1.0, at, pics);
                }
                for (mut x, pieces) in [(x, before), (x + before_w + wide, after)] {
                    for (text, look) in pieces {
                        let w = look.width(&text);
                        look.draw(pg, (x, y), &text, w);
                        x += w;
                    }
                }
                top += height;
            }
        }
    }
}
