use super::draw::{Block, Look, rgb_of};
use super::{
    Baseline, CellRef, Color, Font, HAlign, MAX_COLS, Page, Point, RangeRef, ReadingOrder, Sheet, Style, StyleTable, TextDirection, Underline,
    VAlign, Value, Workbook,
};
use gridcraft_model::ErrorPrintMode;
use unicode_segmentation::UnicodeSegmentation;

pub(super) const PAD_PX: f32 = 2.0;

/// Most lines [`wrap_lines`] returns (it may return one more, the rest of a paragraph).
const MAX_WRAP_LINES: usize = 2000;

pub(super) struct TextLine {
    pub(super) text: String,
    pub(super) direction: TextDirection,
    /// The last of its paragraph, which justified text leaves as it is.
    pub(super) ends: bool,
}

/// Word-wraps `text` to `width` points, keeping each paragraph's base direction on every
/// continuation line.
///
/// Widths are kept as running sums of glyph widths (the sum `text_width` makes), so each
/// character is measured once: re-measuring the line for every word, or the rest of an
/// over-long word for every piece cut from it, made a long paragraph or word quadratic.
/// A paragraph whose width is not that sum is measured as drawn by [`wrap_measured_paragraph`].
pub(super) fn wrap_lines(text: &str, font: Font, size: f32, width: f32, direction: TextDirection) -> Vec<TextLine> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let direction = direction.resolve(para);
        if gridcraft_pdf::width_is_char_sum(font, para, direction) {
            wrap_summed_paragraph(para, font, size, width, direction, &mut out);
        } else {
            let fits = |s: &str| gridcraft_pdf::text_width_with_direction(font, size, s, direction) <= width;
            wrap_measured_paragraph(para, &fits, direction, &mut out);
        }
        if let Some(last) = out.last_mut() {
            last.ends = true;
        }
        if out.len() > MAX_WRAP_LINES {
            return out;
        }
    }
    out
}

fn wrap_summed_paragraph(para: &str, font: Font, size: f32, width: f32, direction: TextDirection, out: &mut Vec<TextLine>) {
    let units_of = |s: &str| -> u64 { s.chars().map(|c| u64::from(font.char_width(c))).sum() };
    let fits = |units: u64| units as f32 * size / 1000.0 <= width;
    let space = units_of(" ");
    let mut line = String::new();
    let mut line_units: u64 = 0;
    for word in para.split(' ') {
        let word_units = units_of(word);
        if line.is_empty() {
            line.push_str(word);
            line_units = word_units;
        } else if fits(line_units + space + word_units) {
            line.push(' ');
            line.push_str(word);
            line_units += space + word_units;
        } else {
            out.push(TextLine { text: std::mem::take(&mut line), direction, ends: false });
            line.push_str(word);
            line_units = word_units;
        }
        if !fits(line_units) && line.graphemes(true).nth(1).is_some() {
            let mut piece = String::new();
            let mut units: u64 = 0;
            for g in line.graphemes(true) {
                let w = units_of(g);
                if !piece.is_empty() && !fits(units + w) {
                    out.push(TextLine { text: std::mem::take(&mut piece), direction, ends: false });
                    units = 0;
                    if out.len() > MAX_WRAP_LINES {
                        return;
                    }
                }
                piece.push_str(g);
                units += w;
            }
            line = piece;
            line_units = units;
        }
        if out.len() > MAX_WRAP_LINES {
            return;
        }
    }
    out.push(TextLine { text: line, direction, ends: false });
}

/// One paragraph of [`wrap_lines`] whose width is not a sum of character widths (shaped Arabic,
/// right-to-left reordering or bidi controls), measuring each candidate line as drawn.
fn wrap_measured_paragraph(para: &str, fits: &impl Fn(&str) -> bool, direction: TextDirection, out: &mut Vec<TextLine>) {
    let mut line = String::new();
    for word in para.split(' ') {
        if !line.is_empty() {
            let candidate = format!("{line} {word}");
            if fits(&candidate) {
                line = candidate;
                continue;
            }
            out.push(TextLine { text: std::mem::take(&mut line), direction, ends: false });
        }
        line = if fits(word) { word.to_string() } else { break_measured_word(word, fits, direction, out) };
        if out.len() > MAX_WRAP_LINES {
            return;
        }
    }
    out.push(TextLine { text: line, direction, ends: false });
}

/// Cuts `word` into the longest grapheme prefixes that fit (at least one grapheme each), pushes
/// all but the last to `out` and returns the last. Each cut gallops from one grapheme, so it
/// measures prefixes about as long as the piece rather than the rest of the word.
fn break_measured_word(word: &str, fits: &impl Fn(&str) -> bool, direction: TextDirection, out: &mut Vec<TextLine>) -> String {
    let ends: Vec<usize> = word.grapheme_indices(true).map(|(i, g)| i + g.len()).collect();
    let (mut start, mut first) = (0, 0);
    loop {
        let len = ends.len().saturating_sub(first);
        let end = |count: usize| ends.get(first + count.saturating_sub(1)).copied().unwrap_or(word.len());
        let fits_prefix = |count: usize| fits(word.get(start..end(count)).unwrap_or_default());
        let (mut fit, mut over, mut probe) = (1, len + 1, 2);
        while fit < len {
            let count = probe.min(len);
            if fits_prefix(count) {
                fit = count;
                probe = count.saturating_mul(2);
            } else {
                over = count;
                break;
            }
        }
        if fit >= len {
            return word.get(start..).unwrap_or_default().to_string();
        }
        while over - fit > 1 {
            let mid = fit + (over - fit) / 2;
            if fits_prefix(mid) {
                fit = mid;
            } else {
                over = mid;
            }
        }
        let cut = end(fit);
        out.push(TextLine { text: word.get(start..cut).unwrap_or_default().to_string(), direction, ends: false });
        start = cut;
        first += fit;
        if out.len() > MAX_WRAP_LINES {
            return word.get(start..).unwrap_or_default().to_string();
        }
    }
}

pub(super) fn font_for(style: &Style) -> Font {
    Font::named(&style.font.name, style.font.bold, style.font.italic)
}

fn text_direction(order: ReadingOrder) -> TextDirection {
    match order {
        ReadingOrder::Context => TextDirection::Context,
        ReadingOrder::LeftToRight => TextDirection::LeftToRight,
        ReadingOrder::RightToLeft => TextDirection::RightToLeft,
    }
}

/// The alignment a cell is laid out with before a right-to-left sheet is mirrored. Explicit Left
/// and Right are swapped there, as in the grid, so they print on the side the user chose.
fn text_align(align: HAlign, value: &Value, direction: TextDirection, right_to_left_sheet: bool) -> HAlign {
    match align {
        HAlign::General => match value {
            Value::Number(_) => HAlign::Right,
            Value::Bool(_) | Value::Error(_) => HAlign::Center,
            _ if direction == TextDirection::RightToLeft && !right_to_left_sheet => HAlign::Right,
            _ => HAlign::Left,
        },
        HAlign::Left if right_to_left_sheet => HAlign::Right,
        HAlign::Right if right_to_left_sheet => HAlign::Left,
        HAlign::CenterAcross | HAlign::Distributed => HAlign::Center,
        HAlign::Justify | HAlign::Fill => HAlign::Left,
        other => other,
    }
}

/// The room to add between the lines of text justified or distributed in the height of a cell.
fn spread_lines(align: VAlign, lines: usize, room: f32) -> f32 {
    if matches!(align, VAlign::Justify | VAlign::Distributed) && lines > 1 { (room / (lines - 1) as f32).max(0.0) } else { 0.0 }
}

/// Is a cell free for text to overflow into?
pub(super) fn empty_for_overflow(sh: &Sheet, c: CellRef, merges: &[RangeRef]) -> bool {
    sh.value_ref(c).is_none_or(|v| v.is_empty()) && !merges.iter().any(|m| m.contains(c))
}

fn extend_text_bounds(sh: &Sheet, c: CellRef, merges: &[RangeRef], k: f32, need: f32, align: HAlign, bounds: (f32, f32)) -> (f32, f32) {
    let (mut clip_l, mut clip_r) = bounds;
    let grow = |dir: i64, mut remaining: f32| -> f32 {
        let mut ext = 0.0;
        let mut col = c.col as i64 + dir;
        while remaining > 0.0 && col >= 0 && col < MAX_COLS as i64 {
            let nc = CellRef::new(c.row, col as u32);
            if !empty_for_overflow(sh, nc, merges) {
                break;
            }
            let width = sh.col_width(nc.col) * k;
            ext += width;
            remaining -= width;
            col += dir;
            if ext > 20_000.0 {
                break;
            }
        }
        ext
    };
    match align {
        HAlign::Right => clip_l -= grow(-1, need),
        HAlign::Center => {
            clip_l -= grow(-1, need / 2.0);
            clip_r += grow(1, need / 2.0);
        }
        _ => clip_r += grow(1, need),
    }
    (clip_l, clip_r)
}

/// Unscaled width of the empty Center Across Selection cells right of `c`, which its text is centred over too.
pub(super) fn center_across_width(styles: &StyleTable, sh: &Sheet, c: CellRef, merges: &[RangeRef]) -> f32 {
    let mut ext = 0.0;
    let mut col = c.col + 1;
    while col < MAX_COLS && ext < 20_000.0 {
        let nc = CellRef::new(c.row, col);
        if !empty_for_overflow(sh, nc, merges) || styles.get(sh.style_id(nc)).align.h != HAlign::CenterAcross {
            break;
        }
        ext += sh.col_width(col);
        col += 1;
    }
    ext
}

#[cfg(test)]
thread_local! {
    /// How often this thread formatted a cell value for print (tests check each cell is formatted once).
    pub(super) static FORMAT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A printed cell's value through the look's number format `code`.
fn format_for_print(v: &Value, code: &str, wb: &gridcraft_model::Workbook) -> gridcraft_numfmt::Formatted {
    #[cfg(test)]
    FORMAT_CALLS.with(|n| n.set(n.get() + 1));
    crate::display::format(v, code, wb)
}

/// `text` with a single space where a `*x` repeat fill would expand (at byte `fill.1`), as
/// [`crate::display::value_text_as`] gives it.
fn with_fill_space(mut text: String, fill: Option<(char, usize)>) -> String {
    if let Some((_, pos)) = fill
        && pos <= text.len()
        && text.is_char_boundary(pos)
    {
        text.insert(pos, ' ');
    }
    text
}

/// Use the row span when a wrapped number is laid out on one upright line.
fn upright_number_extent(alignment: &crate::model::Alignment, numeric: bool, show_formulas: bool, row_extent: f32) -> Option<f32> {
    (alignment.wrap && alignment.rotation.abs() == 90 && numeric && !show_formulas).then_some(row_extent)
}

pub(super) struct TextPlacement<'a> {
    pub cell: CellRef,
    pub look: &'a Look,
    pub rect: (f32, f32, f32, f32),
    pub merged: bool,
    pub merges: &'a [RangeRef],
    pub limits: (f32, f32),
}

/// Text that replaces the formatted value when printing or previewing a cell.
pub fn cell_print_text_override(wb: &Workbook, sh: &Sheet, c: CellRef, value: &Value) -> Option<String> {
    let error_text = match (value, sh.print.error_print_mode) {
        (Value::Error(_), Some(ErrorPrintMode::Blank)) => Some(""),
        (Value::Error(_), Some(ErrorPrintMode::Dash)) => Some("--"),
        (Value::Error(_), Some(ErrorPrintMode::Na)) => Some("#N/A"),
        _ => None,
    };
    if sh.show_formulas
        && (error_text.is_none() || sh.cell(c).is_some_and(|cell| cell.formula.is_some()) && !crate::display::formula_hidden(wb, sh, c))
    {
        return Some(crate::display::cell_text(wb, sh, c));
    }
    error_text.map(str::to_owned)
}

fn text_for_print(
    b: &Block,
    placement: &TextPlacement<'_>,
    value: &Value,
    formatted: gridcraft_numfmt::Formatted,
    font: Font,
    size: f32,
    avail: f32,
) -> String {
    if let Some(text) = cell_print_text_override(b.wb, b.sh, placement.cell, value) {
        return text;
    }
    if placement.look.style.num_fmt.as_str() == "General"
        && let Value::Number(n) = value
    {
        let digit = gridcraft_pdf::text_width(font, size, "0").max(0.1);
        let max_chars = (avail / digit).floor().max(1.0) as usize;
        return gridcraft_numfmt::format_general_fit_in(*n, max_chars.min(11), b.wb.region).unwrap_or_else(|| "#".repeat(max_chars.min(255)));
    }
    // The look's code, which a conditional format can override (#1163), formatted once by the caller.
    with_fill_space(formatted.text, formatted.fill)
}

/// A stretch of a printed line in one font.
struct RichPiece {
    text: String,
    /// Index into the runs' looks.
    look: usize,
    width: f32,
    /// The paragraph ends here.
    ends: bool,
}

/// How a run of formatted text is drawn, at the page's scale.
pub(super) struct RunLook {
    font: Font,
    size: f32,
    /// How far above the line's baseline it stands (superscript), or below (negative).
    rise: f32,
    color: gridcraft_pdf::Rgb,
    underline: Underline,
    strike: bool,
}

impl RunLook {
    pub(super) fn new(font: &gridcraft_model::Font, color: gridcraft_pdf::Rgb, scale: f32) -> RunLook {
        use gridcraft_model::VertAlign;
        let full = font.size.clamp(1.0, 409.0) * scale;
        let (size, rise) = match font.vert {
            VertAlign::Baseline => (full, 0.0),
            VertAlign::Superscript => (full * 0.66, full * 0.33),
            VertAlign::Subscript => (full * 0.66, full * -0.14),
        };
        let face = Font::named(&font.name, font.bold, font.italic);
        RunLook { font: face, size, rise, color, underline: font.underline, strike: font.strike }
    }

    /// The look of a run of a shape's text.
    pub(super) fn of_shape(run: &gridcraft_xlsx::ShapeRun, wb: &Workbook, scale: f32) -> RunLook {
        use gridcraft_xlsx::ShapeFont;
        let name = match &run.font {
            ShapeFont::Minor => &wb.theme.minor_font,
            ShapeFont::Major => &wb.theme.major_font,
            ShapeFont::Named(name) => name,
        };
        let full = run.size * scale;
        RunLook {
            font: Font::named(name, run.bold, run.italic),
            size: if run.rise == 0.0 { full } else { full * 0.66 },
            rise: full * run.rise,
            color: run.color.and_then(|c| rgb_of(c, wb)).unwrap_or([0, 0, 0]),
            underline: if run.underline { Underline::Single } else { Underline::None },
            strike: run.strike,
        }
    }

    pub(super) fn width(&self, text: &str) -> f32 {
        gridcraft_pdf::text_width_with_direction(self.font, self.size, text, TextDirection::LeftToRight)
    }

    /// Draws `text`, `width` points wide, with its lines, on the baseline at `(x, y)`.
    pub(super) fn draw(&self, pg: &mut Page, (x, y): (f32, f32), text: &str, width: f32) {
        pg.text_with_direction(Point::new(x, y - self.rise), self.size, self.font, self.color, text, TextDirection::LeftToRight);
        let thick = (self.size * 0.06).max(0.2);
        let mut rule = |at: f32| pg.stroke_line(x, at, x + width, at, thick, self.color);
        if self.underline != Underline::None {
            rule(y + self.size * 0.12);
            if matches!(self.underline, Underline::Double | Underline::DoubleAccounting) {
                rule(y + self.size * 0.24);
            }
        }
        if self.strike {
            rule(y - self.rise - self.size * 0.3);
        }
    }
}

/// `spans` (text and look) cut into lines at line breaks and, with a `width`, between words, and
/// inside a word too long for a line.
fn rich_lines(spans: &[(String, usize)], looks: &[RunLook], width: Option<f32>) -> Vec<Vec<RichPiece>> {
    let mut lines: Vec<Vec<RichPiece>> = vec![vec![]];
    let mut used = 0.0;
    let measure = |text: &str, look: usize| looks.get(look).map_or(0.0, |l| l.width(text));
    let push = |lines: &mut Vec<Vec<RichPiece>>, text: &str, look: usize, w: f32| {
        let Some(line) = lines.last_mut() else { return };
        match line.last_mut().filter(|p| p.look == look) {
            Some(p) => {
                p.text.push_str(text);
                p.width += w;
            }
            None => line.push(RichPiece { text: text.to_string(), look, width: w, ends: false }),
        }
    };
    // A word can go through several runs: it is gathered until a space or a line break ends it.
    let mut word: Vec<(String, usize, f32)> = vec![];
    let flush = |lines: &mut Vec<Vec<RichPiece>>, word: &mut Vec<(String, usize, f32)>, used: &mut f32| {
        let total: f32 = word.iter().map(|p| p.2).sum();
        let over = |used: f32, w: f32| width.is_some_and(|max| used > 0.0 && used + w > max);
        if over(*used, total) {
            lines.push(vec![]);
            *used = 0.0;
        }
        for (text, look, w) in word.drain(..) {
            if width.is_none_or(|max| *used + w <= max) {
                push(lines, &text, look, w);
                *used += w;
                continue;
            }
            for g in text.graphemes(true) {
                let w = measure(g, look);
                if over(*used, w) {
                    lines.push(vec![]);
                    *used = 0.0;
                }
                push(lines, g, look, w);
                *used += w;
            }
        }
    };
    for (text, look) in spans {
        for (i, para) in text.split('\n').enumerate() {
            if i > 0 {
                flush(&mut lines, &mut word, &mut used);
                if let Some(piece) = lines.last_mut().and_then(|l| l.last_mut()) {
                    piece.ends = true;
                }
                lines.push(vec![]);
                used = 0.0;
            }
            for part in para.split_inclusive(' ') {
                let body = part.strip_suffix(' ').unwrap_or(part);
                if !body.is_empty() {
                    word.push((body.to_string(), *look, measure(body, *look)));
                }
                if body.len() < part.len() {
                    flush(&mut lines, &mut word, &mut used);
                    // A space the line has no room for hangs past its end.
                    let w = measure(" ", *look);
                    push(&mut lines, " ", *look, w);
                    used += w;
                }
            }
            if lines.len() > MAX_WRAP_LINES {
                return lines;
            }
        }
    }
    flush(&mut lines, &mut word, &mut used);
    if width.is_some() {
        // A line that was wrapped is aligned without its last space.
        for line in &mut lines {
            if let Some(p) = line.last_mut().filter(|p| p.text.ends_with(' ')) {
                p.text.pop();
                p.width -= looks.get(p.look).map_or(0.0, |l| l.width(" "));
            }
        }
    }
    lines
}

/// Draws the text of a shape as its file has it, in `rect`.
pub(super) fn draw_shape_text(pg: &mut Page, b: &Block, text: &gridcraft_xlsx::ShapeText, rect: (f32, f32, f32, f32)) {
    use gridcraft_model::{ShapeTextAlign, ShapeTextAnchor};
    use gridcraft_xlsx::LineSpacing;
    struct Line {
        pieces: Vec<RichPiece>,
        x: f32,
        /// From the top of the text to the baseline.
        baseline: f32,
        /// The bullet, the place it goes to.
        bullet: Option<f32>,
        paragraph: usize,
    }
    let [left, top, right, bottom] = text.insets.map(|v| v * b.k);
    let (x, y) = (rect.0 + left, rect.1 + top);
    let (w, h) = ((rect.2 - left - right).max(1.0), (rect.3 - top - bottom).max(0.0));
    let looks: Vec<(Vec<RunLook>, Option<RunLook>)> = text
        .paragraphs
        .iter()
        .map(|p| {
            (p.runs.iter().map(|r| RunLook::of_shape(r, b.wb, b.scale)).collect(), p.bullet.as_ref().map(|r| RunLook::of_shape(r, b.wb, b.scale)))
        })
        .collect();
    let mut lines: Vec<Line> = Vec::new();
    let mut at = 0.0;
    for (i, (p, (runs, bullet))) in text.paragraphs.iter().zip(&looks).enumerate() {
        let margin = p.margin * b.k;
        let first = (margin + p.indent * b.k).max(0.0);
        let spans: Vec<(String, usize)> = p.runs.iter().enumerate().map(|(i, r)| (r.text.replace('\r', ""), i)).collect();
        // The first line starts after its bullet, or with the paragraph's indent.
        let mark = bullet.as_ref().zip(p.bullet.as_ref()).map_or(0.0, |(look, run)| look.width(&run.text));
        let start = if bullet.is_some() { margin.max(first + mark) } else { first };
        let broken = rich_lines(&spans, runs, text.wrap.then_some((w - margin).max(1.0)));
        if i > 0 {
            at += p.before * b.scale;
        }
        for (n, pieces) in broken.into_iter().enumerate() {
            let own = p.runs.first().map_or(11.0, |r| r.size) * b.scale;
            let size = pieces.iter().filter_map(|p| runs.get(p.look)).map(|k| k.size + k.rise.max(0.0)).reduce(f32::max).unwrap_or(own);
            let height = match p.spacing {
                LineSpacing::Times(v) => size * 1.2 * v,
                LineSpacing::Points(v) => v * b.scale,
            };
            let from = if n == 0 { start } else { margin };
            let lw: f32 = pieces.iter().map(|p| p.width).sum();
            let lx = match p.align {
                ShapeTextAlign::Left => from,
                ShapeTextAlign::Center => from + (w - from - lw) / 2.0,
                ShapeTextAlign::Right => w - lw,
            };
            let mark = (n == 0 && bullet.is_some()).then_some(lx - (from - first));
            lines.push(Line { pieces, x: lx, baseline: at + height - size * 0.24, bullet: mark, paragraph: i });
            at += height;
            if lines.len() >= MAX_WRAP_LINES {
                break;
            }
        }
        at += p.after * b.scale;
    }
    let from = match text.anchor {
        ShapeTextAnchor::Top => y,
        ShapeTextAnchor::Middle => y + (h - at) / 2.0,
        ShapeTextAnchor::Bottom => y + h - at,
    };
    for line in &lines {
        let (Some((runs, bullet)), Some(p)) = (looks.get(line.paragraph), text.paragraphs.get(line.paragraph)) else { continue };
        let baseline = from + line.baseline;
        if let (Some(at), Some(look), Some(run)) = (line.bullet, bullet, &p.bullet) {
            look.draw(pg, (x + at, baseline), &run.text, look.width(&run.text));
        }
        let mut lx = x + line.x;
        for piece in &line.pieces {
            if let Some(look) = runs.get(piece.look) {
                look.draw(pg, (lx, baseline), &piece.text, piece.width);
            }
            lx += piece.width;
        }
    }
}

/// Draws text with several fonts in one cell, each run in its own. `cell_color` is the cell's text
/// colour and whether a conditional format sets it, which goes over the runs' own.
fn draw_rich(
    pg: &mut Page,
    b: &Block,
    placement: &TextPlacement<'_>,
    rich: &gridcraft_model::RichText,
    (cell_color, recolored): (gridcraft_pdf::Rgb, bool),
    wrap: bool,
    h_align: HAlign,
) {
    let (x, y, w, h) = placement.rect;
    let st = &placement.look.style;
    let pad = PAD_PX * b.k;
    let indent = st.align.indent as f32 * 9.0 * b.k;
    let avail = (w - 2.0 * pad - indent).max(0.0);
    let looks_at = |scale: f32| -> Vec<RunLook> {
        let look = |(_, run): (&str, &gridcraft_model::TextRun)| match &run.font {
            Some(font) => {
                let color = rgb_of(font.color, b.wb).filter(|_| !recolored);
                RunLook::new(font, color.unwrap_or(if recolored { cell_color } else { [0, 0, 0] }), scale)
            }
            None => RunLook::new(&st.font, cell_color, scale),
        };
        rich.spans().into_iter().map(look).collect()
    };
    let drawn = |(i, (t, run)): (usize, (&str, &gridcraft_model::TextRun))| {
        let text = if wrap { t.replace('\r', "") } else { t.replace(['\n', '\r'], " ") };
        let font = run.font.as_ref().map_or(&st.font.name, |f| &f.name);
        (gridcraft_model::symbol_text(font, &text).unwrap_or(text), i)
    };
    let spans: Vec<(String, usize)> = rich.spans().into_iter().enumerate().map(drawn).collect();
    let mut looks = looks_at(b.scale);
    let mut lines = rich_lines(&spans, &looks, wrap.then_some(avail.max(1.0)));
    let line_width = |line: &[RichPiece]| line.iter().map(|p| p.width).sum::<f32>();
    let mut tw = lines.iter().map(|l| line_width(l)).fold(0.0, f32::max);
    if st.align.shrink && !st.align.wraps() && tw > avail && tw > 0.0 {
        looks = looks_at(b.scale * (avail / tw).max(0.05));
        lines = rich_lines(&spans, &looks, None);
        tw = lines.iter().map(|l| line_width(l)).fold(0.0, f32::max);
    }
    // Each line is as tall as its largest letters; an empty one as the cell's.
    let cell_size = st.font.size.clamp(1.0, 409.0) * b.scale;
    let sizes: Vec<f32> = lines
        .iter()
        .map(|l| l.iter().filter_map(|p| looks.get(p.look)).map(|k| k.size + k.rise.max(0.0)).reduce(f32::max).unwrap_or(cell_size))
        .collect();
    let total: f32 = sizes.iter().map(|s| s * 1.2).sum();
    let spread = spread_lines(st.align.v, lines.len(), h - 2.0 * pad - total);
    let mut top = match st.align.v {
        VAlign::Top | VAlign::Justify => y + pad,
        VAlign::Distributed if lines.len() > 1 => y + pad,
        VAlign::Center | VAlign::Distributed => y + (h - total) / 2.0,
        VAlign::Bottom => y + h - pad - total,
    };
    let across_on = st.align.h == HAlign::CenterAcross && !wrap && !placement.merged;
    let across = if across_on { center_across_width(&b.wb.styles, b.sh, placement.cell, placement.merges) * b.kx } else { 0.0 };
    let (mut clip_l, mut clip_r) = (x, x + w + across);
    let need = tw + 2.0 * pad + indent - w;
    if !wrap && !placement.merged && across <= 0.0 && need > 0.0 {
        (clip_l, clip_r) = extend_text_bounds(b.sh, placement.cell, placement.merges, b.kx, need, h_align, (clip_l, clip_r));
    }
    let (clip_l, clip_r) = (clip_l.max(placement.limits.0), clip_r.min(placement.limits.1));
    if clip_r <= clip_l {
        return;
    }
    pg.save();
    pg.clip_rect(b.text_x(clip_l, clip_r - clip_l), y, (clip_r - clip_l).max(0.0), h);
    let count = lines.len();
    for (i, (line, size)) in lines.iter().zip(&sizes).enumerate() {
        let baseline = top + size * 0.98;
        top += size * 1.2 + spread;
        if baseline - size > y + h || baseline < y - size {
            continue;
        }
        let lw = line_width(line);
        let lx = match h_align {
            HAlign::Right => x + w - pad - lw - indent,
            HAlign::Center => x + (w + across - lw) / 2.0,
            _ => x + pad + indent,
        };
        let mut lx = b.text_x(lx, lw);
        let ends = i + 1 == count || line.last().is_some_and(|p| p.ends);
        if wrap && (st.align.h == HAlign::Distributed || st.align.h == HAlign::Justify && !ends) {
            // The spaces between words, not the ones a line ends in, take up what is left.
            let whole: String = line.iter().map(|p| p.text.as_str()).collect();
            let end = whole.trim_end_matches(' ').len();
            let gaps = whole.get(..end).unwrap_or_default().matches(' ').count();
            let hanging: f32 = whole.len().saturating_sub(end) as f32 * line.last().and_then(|p| looks.get(p.look)).map_or(0.0, |k| k.width(" "));
            let room = avail - lw + hanging;
            if gaps > 0 && room > 0.0 {
                let more = room / gaps as f32;
                lx = b.text_x(x + pad + indent, avail);
                for p in line {
                    let Some(k) = looks.get(p.look) else { continue };
                    for part in p.text.split_inclusive(' ') {
                        let w = k.width(part) + if part.ends_with(' ') { more } else { 0.0 };
                        k.draw(pg, (lx, baseline), part, w);
                        lx += w;
                    }
                }
                continue;
            }
        }
        for p in line {
            let Some(k) = looks.get(p.look) else { continue };
            k.draw(pg, (lx, baseline), &p.text, p.width);
            lx += p.width;
        }
    }
    pg.restore();
}

pub(super) fn draw_text(pg: &mut Page, b: &Block, placement: TextPlacement<'_>) {
    let TextPlacement { cell: c, look: l, rect, merged, merges, limits } = placement;
    let icon = if l.cf.as_ref().is_some_and(|cf| cf.icon.is_some()) { (15.0 * b.k).min(rect.2) } else { 0.0 };
    let rect = (rect.0 + icon, rect.1, rect.2 - icon, rect.3);
    let (x, y, w, h) = rect;
    let sh = b.sh;
    let wb = b.wb;
    let v = sh.value(c);
    if v.is_empty() || l.cf.as_ref().is_some_and(|cf| cf.hide_value) {
        return;
    }
    if !sh.show_zeros && v.as_f64() == Some(0.0) {
        return;
    }
    let st = &l.style;
    let mut size = st.font.size.clamp(1.0, 409.0) * b.scale;
    let font = font_for(st);
    let pad = PAD_PX * b.k;
    let indent = st.align.indent as f32 * 9.0 * b.k;
    let avail = (w - 2.0 * pad - indent).max(0.0);
    let upright_avail = (h - 2.0 * pad).max(0.0);
    let code = st.num_fmt.as_str();
    let formatted = format_for_print(&v, code, wb);
    let filled = formatted.fill.map(|(c, at)| (c, at, formatted.text.clone()));
    let mut color = formatted.color.and_then(gridcraft_numfmt::FormatColor::rgb).or_else(|| rgb_of(st.font.color, wb)).unwrap_or([0, 0, 0]);
    if l.cf.as_ref().and_then(|x| x.style.as_ref()).is_some_and(|s| s.font.color != Color::Auto) {
        color = rgb_of(st.font.color, wb).unwrap_or(color);
    }
    let is_num = matches!(v, Value::Number(_));
    let wrap = st.align.wraps() && crate::display::cell_can_wrap(wb, sh, c, &v);
    let rot = st.align.rotation;
    let upright_number = upright_number_extent(&st.align, is_num, sh.show_formulas, upright_avail);
    let fit_width = upright_number.unwrap_or(avail);
    let mut text = text_for_print(b, &placement, &v, formatted, font, size, fit_width);
    if !wrap {
        text = text.replace(['\n', '\r'], " ");
    }
    if text.is_empty() {
        return;
    }
    let direction = text_direction(st.align.reading_order.unwrap_or_default()).resolve(&text);
    // Rotated, stacked and right-to-left text is laid out whole, in the cell's font.
    if rot == 0
        && direction != TextDirection::RightToLeft
        && let Some(rich) = sh.cell(c).and_then(|cell| cell.rich_text())
        && text.chars().eq(rich.text.chars().map(|ch| if !wrap && matches!(ch, '\n' | '\r') { ' ' } else { ch }))
    {
        let recolored = l.cf.as_ref().and_then(|x| x.style.as_ref()).is_some_and(|s| s.font.color != Color::Auto);
        let h_align = text_align(st.align.h, &v, direction, sh.right_to_left);
        return draw_rich(pg, b, &TextPlacement { cell: c, look: l, rect, merged, merges, limits }, rich, (color, recolored), wrap, h_align);
    }
    if let Some(drawn) = gridcraft_model::symbol_text(&st.font.name, &text) {
        text = drawn;
    }
    let mut tw = gridcraft_pdf::text_width_with_direction(font, size, &text, direction);
    if st.align.shrink && !st.align.wraps() && tw > fit_width && tw > 0.0 {
        size = (size * fit_width / tw).max(1.0);
        tw = gridcraft_pdf::text_width_with_direction(font, size, &text, direction);
    }
    // What fits in Excel, whose letters are a whole number of pixels wide, is drawn as small as it takes.
    let slack = fit_width * gridcraft_model::digit_slack(&st.font) + 1.5 * b.k;
    if is_num && !wrap && tw > fit_width + 0.01 && tw <= slack && !sh.show_formulas {
        size *= fit_width / tw;
        tw = fit_width;
    } else if is_num && !wrap && tw > fit_width + 0.01 && !sh.show_formulas {
        let hash = gridcraft_pdf::text_width(font, size, "#").max(0.1);
        text = "#".repeat(((fit_width / hash).floor().max(1.0) as usize).min(255));
        tw = gridcraft_pdf::text_width_with_direction(font, size, &text, direction);
    }
    // A character repeated to fill the cell (`*` in a format): what is before it goes to the left
    // edge and what is after to the right one, as the currency sign and the amount of accounting formats.
    if let Some((c, at, whole)) = filled
        && !wrap
        && rot == 0
        && direction != TextDirection::RightToLeft
        && text == with_fill_space(whole.clone(), Some((c, at)))
        && let Some((before, after)) = whole.split_at_checked(at)
    {
        let width = |t: &str| gridcraft_pdf::text_width_with_direction(font, size, t, direction);
        let room = (avail - width(before) - width(after)).max(0.0);
        let one = width(c.encode_utf8(&mut [0; 4]));
        let fill = if c.is_whitespace() || one <= 0.0 { String::new() } else { c.to_string().repeat(((room / one) as usize).min(500)) };
        let look = RunLook { font, size, rise: 0.0, color, underline: st.font.underline, strike: st.font.strike };
        let baseline = match st.align.v {
            VAlign::Top => y + pad + size * 0.8,
            VAlign::Center | VAlign::Justify | VAlign::Distributed => y + h / 2.0 + size * 0.33,
            VAlign::Bottom => y + h - pad - size * 0.22,
        };
        pg.save();
        pg.clip_rect(b.text_x(x.max(limits.0), w), y, w, h);
        let end = x + w - pad - width(after);
        for (left, part) in [(x + pad, before), (end - width(&fill), fill.as_str()), (end, after)] {
            let w = width(part);
            if !part.trim().is_empty() {
                look.draw(pg, (b.text_x(left, w), baseline), part, w);
            }
        }
        pg.restore();
        return;
    }
    // Text that fills the cell is repeated as many times as it goes in whole.
    if st.align.h == HAlign::Fill && !wrap && rot == 0 && tw > 0.0 && tw * 2.0 <= avail {
        text = text.repeat(((avail / tw) as usize).clamp(1, 500));
        tw = gridcraft_pdf::text_width_with_direction(font, size, &text, direction);
    }
    let h_align = text_align(st.align.h, &v, direction, sh.right_to_left);
    let rotated = rot != 0 && rot != 255;
    // Rotated text wraps along its own direction: upright (±90°) text to the row height.
    let lines: Vec<TextLine> = match (wrap, rotated) {
        (true, false) => wrap_lines(&text, font, size, avail.max(size), direction),
        (true, true) if rot.abs() == 90 => wrap_lines(&text, font, size, upright_avail.max(size), direction),
        (true, true) => vec![TextLine { text: text.lines().next().unwrap_or_default().to_string(), direction, ends: false }],
        (false, _) => vec![TextLine { text, direction, ends: false }],
    };
    let extents = lines
        .iter()
        .filter_map(|line| pg.text_vertical_extents_with_direction(font, size, &line.text, line.direction))
        .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
        .map(|(ascent, descent)| (ascent.max(size * 0.8), descent.max(size * 0.22)));
    let line_h = extents.map_or(size * 1.2, |(ascent, descent)| (ascent + descent + size * 0.2).max(size * 1.2));
    let n = lines.len().max(1) as f32;
    let line_h = line_h + if rot == 0 { spread_lines(st.align.v, lines.len(), h - 2.0 * pad - n * line_h) } else { 0.0 };
    let first_baseline = if let Some((ascent, descent)) = extents {
        match st.align.v {
            VAlign::Top => y + pad + ascent,
            VAlign::Center | VAlign::Justify | VAlign::Distributed => y + (h - (n - 1.0) * line_h - ascent - descent) / 2.0 + ascent,
            VAlign::Bottom => y + h - pad - descent - (n - 1.0) * line_h,
        }
    } else {
        match st.align.v {
            VAlign::Top => y + pad + size * 0.8,
            VAlign::Center | VAlign::Justify | VAlign::Distributed => y + (h - n * line_h) / 2.0 + line_h * 0.5 + size * 0.33,
            VAlign::Bottom => y + h - pad - size * 0.22 - (n - 1.0) * line_h,
        }
    };
    let first_baseline = match st.align.v {
        VAlign::Justify => y + pad + extents.map_or(size * 0.8, |e| e.0),
        VAlign::Distributed if lines.len() > 1 => y + pad + extents.map_or(size * 0.8, |e| e.0),
        _ => first_baseline,
    };
    // Overflow into empty neighbours (single-line text, not merged).
    // Center Across Selection spans the empty Center Across cells to its right; the text stays within that run.
    let spans = st.align.h == HAlign::CenterAcross && !wrap && !merged && rot == 0;
    let across = if spans { center_across_width(&wb.styles, sh, c, merges) * b.kx } else { 0.0 };
    let (mut clip_l, mut clip_r) = (x, x + w + across);
    if !wrap && !merged && !is_num && st.align.h != HAlign::Fill && rot.abs() != 90 && across <= 0.0 && tw + 2.0 * pad + indent > w {
        let need = tw + 2.0 * pad + indent - w;
        (clip_l, clip_r) = extend_text_bounds(sh, c, merges, b.kx, need, h_align, (clip_l, clip_r));
    }
    let clip_l = clip_l.max(limits.0);
    let clip_r = clip_r.min(limits.1);
    if clip_r <= clip_l {
        return;
    }
    pg.save();
    pg.clip_rect(b.text_x(clip_l, clip_r - clip_l), y, (clip_r - clip_l).max(0.0), h);
    if rotated {
        // Rotated text: anchored at the bottom-left (upward) or top-left (downward) of the cell.
        // Wrapped lines stack rightward for upward text and leftward for downward text, so
        // downward text starts its first line far enough in for the last to end at the left pad.
        let deg = (rot as f32).clamp(-90.0, 90.0);
        let angle = -deg.to_radians();
        let last = lines.len().saturating_sub(1) as f32;
        let glyph_ascent = extents.map_or(size * 0.8, |e| e.0);
        // A downward upright number starts at the top pad. Glyph ascent extends sideways.
        let downward_inset = upright_number.map_or(glyph_ascent, |_| 0.0);
        for (i, t) in lines.iter().enumerate() {
            let i = i as f32;
            let (ox, oy) = if deg > 0.0 {
                (x + pad + glyph_ascent * deg.to_radians().sin() + i * line_h, y + h - pad)
            } else {
                (x + pad + (last - i) * line_h, y + pad + downward_inset)
            };
            let tw = gridcraft_pdf::text_width_with_direction(font, size, &t.text, t.direction);
            let (sn, cs) = angle.sin_cos();
            let (ascent, descent) = extents.unwrap_or((size * 0.8, size * 0.22));
            let ox = if sh.right_to_left { b.mirror_axis - ox - tw * cs - (ascent - descent) * sn } else { ox };
            pg.text_rotated_with_direction(Baseline { origin: Point::new(ox, oy), angle }, size, font, color, &t.text, t.direction);
        }
        pg.restore();
        return;
    }
    if rot == 255 {
        // Vertical stacked text.
        let stacked: String = lines.iter().map(|line| line.text.as_str()).collect();
        let chars: Vec<&str> = stacked.graphemes(true).take(500).collect();
        let mut yy = y + pad + extents.map_or(size * 0.8, |e| e.0);
        for ch in chars {
            let cw = gridcraft_pdf::text_width(font, size, ch);
            pg.text_with_direction(Point::new(b.text_x(x + (w - cw) / 2.0, cw), yy), size, font, color, ch, direction);
            yy += line_h;
            if yy > y + h + line_h {
                break;
            }
        }
        pg.restore();
        return;
    }
    for (i, line) in lines.iter().enumerate() {
        let lw = gridcraft_pdf::text_width_with_direction(font, size, &line.text, line.direction);
        let lx = match h_align {
            HAlign::Right => x + w - pad - lw - indent,
            HAlign::Center => x + (w + across - lw) / 2.0,
            _ => x + pad + indent,
        };
        let ly = first_baseline + i as f32 * line_h;
        if ly - size > y + h || ly < y - line_h {
            continue;
        }
        let lx = b.text_x(lx, lw);
        if wrap && line.direction != TextDirection::RightToLeft && (st.align.h == HAlign::Distributed || st.align.h == HAlign::Justify && !line.ends)
        {
            let words: Vec<&str> = line.text.split(' ').filter(|w| !w.is_empty()).collect();
            let width = |t: &str| gridcraft_pdf::text_width_with_direction(font, size, t, line.direction);
            let room = avail - words.iter().map(|w| width(w)).sum::<f32>();
            if words.len() > 1 && room > 0.0 {
                let gap = room / (words.len() - 1) as f32;
                let look = RunLook { font, size, rise: 0.0, color, underline: st.font.underline, strike: st.font.strike };
                let mut at = b.text_x(x + pad + indent, avail);
                for (i, word) in words.iter().enumerate() {
                    let gap = if i + 1 < words.len() { gap } else { 0.0 };
                    let w = width(word) + gap;
                    look.draw(pg, (at, ly), word, w);
                    at += w;
                }
                continue;
            }
        }
        pg.text_with_direction(Point::new(lx, ly), size, font, color, &line.text, line.direction);
        if st.font.underline != Underline::None {
            let uw = (size * 0.06).max(0.2);
            pg.stroke_line(lx, ly + size * 0.12, lx + lw, ly + size * 0.12, uw, color);
            if matches!(st.font.underline, Underline::Double | Underline::DoubleAccounting) {
                pg.stroke_line(lx, ly + size * 0.24, lx + lw, ly + size * 0.24, uw, color);
            }
        }
        if st.font.strike {
            pg.stroke_line(lx, ly - size * 0.3, lx + lw, ly - size * 0.3, (size * 0.06).max(0.2), color);
        }
    }
    pg.restore();
}
