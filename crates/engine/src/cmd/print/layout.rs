use std::borrow::Cow;

use gridcraft_formula::{BinOp, Expr};

use super::draw::cell_look;
use super::header_footer::HF_FIXED_SIDE_MARGIN;
use super::text::{PAD_PX, cell_print_text_override, empty_for_overflow, font_for};
use super::{
    Anchor, CellRef, HAlign, Json, MAX_COLS, MAX_PAGES, MAX_ROWS, Orientation, PX_TO_PT, PageOrder, PatternType, PrintSettings, RangeRef, Result,
    Sheet, Value, Visibility, Workbook, bad, bool_param, split_sheet, str_param,
};

/// Cells in a page block above which only stored cells are visited (not every grid position).
pub(super) const DENSE_BLOCK: u64 = 60_000;

// ---------------------------------------------------------------- paper

static USUAL_PAPER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Sets the paper of sheets that state none, once: that of the reader's printer or country.
/// Letter until then.
pub fn use_usual_paper(name: &str) {
    let _ = USUAL_PAPER.set(name.to_string());
}

/// Paper size in points, as named (see `gridcraft_model::paper`). The empty name of a file that
/// stated no paper stands for the usual one ([`use_usual_paper`]); unknown names, for Letter.
pub fn paper_size(name: &str) -> (f32, f32) {
    let name = if name.is_empty() { USUAL_PAPER.get().map_or(name, String::as_str) } else { name };
    gridcraft_model::paper::size_pt(name).unwrap_or((612.0, 792.0))
}

// ---------------------------------------------------------------- layout

/// The pagination of one sheet.
#[derive(Clone, Debug)]
pub struct SheetLayout {
    pub sheet: usize,
    pub settings: PrintSettings,
    pub page_w: f32,
    pub page_h: f32,
    /// Left, right, top, bottom, header, footer margins in points.
    pub margins: [f32; 6],
    pub scale: f32,
    /// How much wider columns are on paper than on screen ([`Workbook::print_stretch`]).
    pub stretch: f32,
    pub area: RangeRef,
    pub row_bands: Vec<(u32, u32)>,
    pub col_bands: Vec<(u32, u32)>,
    /// Pages in print order: (row band, column band).
    pub pages: Vec<(usize, usize)>,
    pub title_rows: Option<(u32, u32)>,
    pub title_cols: Option<(u32, u32)>,
    /// Heading sizes in sheet pixels (0 when headings are off).
    pub heading_w: f32,
    pub heading_h: f32,
    /// Manual page breaks apply (they don't when the sheet is fitted to pages).
    pub manual_breaks: bool,
}

impl SheetLayout {
    pub(super) fn k(&self) -> f32 {
        PX_TO_PT * self.scale
    }
    /// [`Self::k`] for the widths and places of columns.
    pub(super) fn kx(&self) -> f32 {
        self.k() * self.stretch
    }
    pub(crate) fn avail(&self) -> (f32, f32) {
        let [l, r, t, b, ..] = self.margins;
        ((self.page_w - l - r).max(36.0), (self.page_h - t - b).max(36.0))
    }
    /// Left and right margins, in points, that header and footer sections line up with: the
    /// page's side margins with Align with Page Margins on, otherwise 0.7 inch on each side, at
    /// most a quarter of the page width.
    pub(crate) fn hf_sides(&self) -> (f32, f32) {
        if self.settings.hf_align_with_margins {
            (self.margins[0], self.margins[1])
        } else {
            let side = HF_FIXED_SIDE_MARGIN.min(self.page_w / 4.0);
            (side, side)
        }
    }
    /// Scale of header and footer text: the print scale with Scale with Document on, otherwise 1.
    pub(crate) fn hf_text_scale(&self) -> f32 {
        if self.settings.hf_scale_with_doc { self.scale } else { 1.0 }
    }
}

/// Options shared by the print commands.
#[derive(Clone, Debug, Default)]
pub struct PrintOptions {
    pub all_sheets: bool,
    /// Areas of the active sheet to print instead of its print area, in order (Print Selection).
    pub ranges: Vec<RangeRef>,
    pub fit_to_page: Option<bool>,
    /// The page range (File › Print's Pages … to …): 1-based page numbers counted over the
    /// whole job in sheet order. `None` = from the first page, to the last.
    pub from: Option<usize>,
    pub to: Option<usize>,
}

impl PrintOptions {
    pub(super) fn from_params(p: &Json, cmd: &str) -> Result<PrintOptions> {
        let all_sheets = match str_param(p, "sheets") {
            None | Some("active") => false,
            Some("all") | Some("workbook") => true,
            Some(other) => return Err(bad(cmd, format!("`sheets` must be active or all, not `{other}`"))),
        };
        let mut ranges = Vec::new();
        if let Some(r) = str_param(p, "range").map(str::trim).filter(|r| !r.is_empty()) {
            for part in split_areas(r) {
                ranges.push(RangeRef::parse(split_sheet(part.trim()).1.trim()).ok_or_else(|| bad(cmd, format!("not a range: `{r}`")))?);
            }
        }
        let (from, to) = (page_param(p, "from", cmd)?, page_param(p, "to", cmd)?);
        Ok(PrintOptions { all_sheets, ranges, fit_to_page: bool_param(p, "fitToPage"), from, to })
    }

    /// The first and last page that print out of a job of `total` pages (1-based, inclusive),
    /// as Excel measures them: `from` after the last page is an error (nothing to print), `to`
    /// past the last page stops at the last page, and `from` greater than `to` prints the pages
    /// between them (3 to 2 prints pages 2 and 3).
    pub(super) fn page_span(&self, total: usize, cmd: &str) -> Result<(usize, usize)> {
        let span = craft_pages::range::print_page_span(total, self.from, self.to).map_err(|first| {
            let pages = if total == 1 { "1 page".to_string() } else { format!("{total} pages") };
            bad(cmd, format!("nothing to print: the job has {pages} and the page range starts at page {first}"))
        })?;
        Ok((span.start + 1, span.end))
    }
}

/// A page-number param (`from`, `to`): a whole number from 1, as a number or as text. Absent,
/// `null` or empty text means no bound.
fn page_param(p: &Json, key: &str, cmd: &str) -> Result<Option<usize>> {
    let n = match p.get(key) {
        None | Some(Json::Null) => return Ok(None),
        Some(Json::String(t)) if t.trim().is_empty() => return Ok(None),
        Some(Json::String(t)) => t.trim().parse::<u64>().ok(),
        // 2.0 is a whole number; 2.5, -1 and 0 are not page numbers.
        Some(Json::Number(n)) => n.as_u64().or_else(|| n.as_f64().filter(|v| v.fract() == 0.0 && *v >= 1.0).map(|v| v as u64)),
        Some(_) => None,
    };
    match n {
        Some(n) if n >= 1 => Ok(Some(usize::try_from(n).unwrap_or(usize::MAX))),
        _ => Err(bad(cmd, format!("`{key}` must be a page number from 1, not {}", p.get(key).map(Json::to_string).unwrap_or_default()))),
    }
}

/// Splits a multi-area reference at the commas outside quoted sheet names, so each area keeps
/// its own optional `Sheet!` prefix.
fn split_areas(r: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut quoted) = (0, false);
    for (i, c) in r.char_indices() {
        match c {
            '\'' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&r[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&r[start..]);
    parts
}

/// The cells that leave a mark on paper: those with a value or formula, a fill or a border, and
/// tables and sparklines. A cell with only a font or a number format does not.
fn marked_range(wb: &Workbook, sh: &Sheet) -> Option<RangeRef> {
    let marks: Vec<bool> = wb
        .styles
        .iter()
        .map(|(_, st)| {
            let b = &st.borders;
            st.fill.pattern != PatternType::None || [b.left, b.right, b.top, b.bottom, b.diag_down, b.diag_up].iter().any(|line| !line.is_none())
        })
        .collect();
    let mut range: Option<(CellRef, CellRef)> = None;
    let mut add = |a: CellRef, b: CellRef| {
        let (from, to) = range.get_or_insert((a, b));
        *from = CellRef::new(from.row.min(a.row), from.col.min(a.col));
        *to = CellRef::new(to.row.max(b.row), to.col.max(b.col));
    };
    for (at, cell) in sh.cells.iter() {
        if !cell.value.is_empty() || cell.formula.is_some() || marks.get(cell.style.0 as usize) == Some(&true) {
            add(at, at);
        }
    }
    for r in sh.spill_ranges.values().chain(sh.tables.iter().map(|t| &t.range)) {
        add(r.start, r.end);
    }
    for spark in &sh.sparklines {
        add(spark.cell, spark.cell);
    }
    range.map(|(a, b)| RangeRef::new(a, b))
}

/// The ranges of a print area that is more than one range (several, or a table), each printed on
/// its own pages.
fn print_areas(wb: &Workbook, si: usize) -> Vec<RangeRef> {
    let mut areas = Vec::new();
    let mut pending: Vec<Expr> = wb.print_area_name(si).and_then(|n| gridcraft_formula::parse_name(&n.formula).ok()).into_iter().collect();
    while let Some(e) = pending.pop() {
        match e {
            Expr::Paren(x) => pending.push(*x),
            Expr::Binary(BinOp::Union, a, b) => pending.extend([*b, *a]),
            Expr::Struct(s) => {
                let found = gridcraft_calc::eval::resolve_struct(wb, si, CellRef::new(0, 0), &s);
                areas.extend(found.ok().filter(|a| a.sheet == si).map(|a| a.range));
            }
            e => {
                let found = wb.reference_areas(si, &gridcraft_formula::print(&e));
                areas.extend(found.into_iter().flatten().filter(|(on, _)| *on == si).map(|(_, r)| r));
            }
        }
    }
    areas
}

/// The range a sheet prints: its print area, else from A1 to its last cell with something to see,
/// grown to cover drawing objects that print. `None` when there is nothing to print.
pub fn print_range(wb: &Workbook, sh: &Sheet) -> Option<RangeRef> {
    if let Some(a) = sh.print.print_area {
        return Some(trim_full(wb, sh, a));
    }
    if let Some(a) = wb.sheet_index(&sh.name).and_then(|si| print_areas(wb, si).first().copied()) {
        return Some(trim_full(wb, sh, a));
    }
    // Excel leaves the empty rows and columns before the first cell on the paper.
    let from_a1 = |r: RangeRef| RangeRef::new(CellRef::new(0, 0), r.end);
    let mut r = marked_range(wb, sh);
    if sh.print.draft {
        return r.map(from_a1);
    }
    let mut grow = |a: &Anchor| {
        let x = sh.col_left(a.cell.col) + a.dx as f64;
        let y = sh.row_top(a.cell.row) + a.dy as f64;
        let end = CellRef::new(sh.row_at(y + a.height.max(0.0) as f64), sh.col_at(x + a.width.max(0.0) as f64));
        let ar = RangeRef::new(a.cell, end);
        r = Some(r.map_or(ar, |u| u.union(&ar)));
    };
    for c in &sh.charts {
        grow(&c.anchor);
    }
    for i in &sh.images {
        grow(&i.anchor);
    }
    for s in &sh.shapes {
        grow(&s.anchor);
    }
    for part in sh.kept_objects.iter().filter(|o| o.print).flat_map(|o| o.placed()) {
        grow(part.anchor());
    }
    for c in sh.controls.iter().filter(|c| c.print) {
        grow(&c.anchor);
    }
    r.map(from_a1)
}

/// Widens the used range to the right so that plain text overflowing past its last column is not clipped (#2333).
/// A print area set by the user is kept as it is.
fn grow_for_overflow(wb: &Workbook, si: usize, sh: &Sheet, r: RangeRef) -> RangeRef {
    let last = r.end.col;
    if sh.print.print_area.is_some() || !print_areas(wb, si).is_empty() || sh.show_formulas || last + 1 >= MAX_COLS {
        return r;
    }
    let mut cf = crate::cf::CfCache::new();
    let mut extra = 0.0f32;
    let stretch = wb.print_stretch();
    for (c, _) in sh.cells.iter_range(r) {
        let v = sh.value(c);
        // draw_block skips text whose cell has no width or height, so hidden rows and columns cannot widen the range.
        if v.is_empty() || matches!(v, Value::Number(_)) || sh.row_height(c.row) <= 0.0 || sh.col_width(c.col) <= 0.0 {
            continue;
        }
        // The look the cell is drawn with: table style and conditional formats can change the font.
        let look = cell_look(wb, si, sh, c, &mut cf);
        let st = &look.style;
        let a = &st.align;
        if a.wraps()
            || a.shrink
            || a.rotation != 0
            || matches!(a.h, HAlign::Right | HAlign::CenterAcross)
            || look.cf.as_ref().is_some_and(|l| l.hide_value)
            || sh.merges.iter().any(|m| m.contains(c))
        {
            continue;
        }
        let text = cell_print_text_override(wb, sh, c, &v).unwrap_or_else(|| crate::display::value_text_as(wb, &v, st.num_fmt.as_str()));
        if text.is_empty() {
            continue;
        }
        let text = text.replace(['\n', '\r'], " ");
        let tw = gridcraft_pdf::text_width(font_for(st), st.font.size.clamp(1.0, 409.0), &text) / PX_TO_PT;
        let mut need = tw + 2.0 * PAD_PX + f32::from(a.indent) * 9.0 - sh.col_width(c.col) * stretch;
        let general_centered = a.h == HAlign::General && matches!(v, Value::Bool(_) | Value::Error(_));
        if general_centered || matches!(a.h, HAlign::Center | HAlign::Distributed) {
            need /= 2.0;
        }
        // Text stops at the first non-empty neighbour, as draw_text does.
        let mut col = c.col;
        while need > 0.0 && col < last {
            col += 1;
            if !empty_for_overflow(sh, CellRef::new(c.row, col), &sh.merges) {
                need = 0.0;
            }
            need -= sh.col_width(col) * stretch;
        }
        extra = extra.max(need);
    }
    let mut end = last;
    while extra > 0.0 && end + 1 < MAX_COLS && end - last < 255 {
        end += 1;
        extra -= sh.col_width(end) * stretch;
    }
    RangeRef::new(r.start, CellRef::new(r.end.row, end))
}

/// Whole rows/columns are trimmed to the used range.
fn trim_full(wb: &Workbook, sh: &Sheet, r: RangeRef) -> RangeRef {
    if !(r.is_full_cols() || r.is_full_rows()) {
        return r;
    }
    match marked_range(wb, sh) {
        Some(u) => r.intersection(&RangeRef::new(CellRef::new(0, 0), u.end)).unwrap_or(RangeRef::cell(r.start)),
        None => RangeRef::cell(r.start),
    }
}

/// Splits `start..=end` into bands whose sizes fit `avail(band_start)`; `breaks` force a new
/// band before a line. Stops after `cap` bands.
pub(super) fn bands(start: u32, end: u32, size: impl Fn(u32) -> f32, avail: impl Fn(u32) -> f32, breaks: &[u32], cap: usize) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut cur = start;
    let mut used = 0.0f32;
    let mut room = avail(start);
    let mut line = start;
    loop {
        let sz = size(line);
        let manual = line > cur && breaks.binary_search(&line).is_ok();
        if line > cur && (manual || used + sz > room + 0.01) {
            out.push((cur, line - 1));
            if out.len() >= cap {
                return out;
            }
            cur = line;
            used = 0.0;
            room = avail(line);
        }
        used += sz;
        if line >= end {
            break;
        }
        line += 1;
    }
    out.push((cur, end));
    out
}

fn title_span(t: Option<(u32, u32)>, max: u32) -> Option<(u32, u32)> {
    let (a, b) = t?;
    let (a, b) = (a.min(b), a.max(b));
    if a >= max {
        return None;
    }
    // Repeated titles are capped (Excel needs them to fit on a page anyway).
    Some((a, b.min(max - 1).min(a.saturating_add(499))))
}

/// The workbook to print: `wb` with its chart sheets when all of it is asked for.
pub fn printed_workbook<'a>(wb: &'a Workbook, opts: &PrintOptions) -> Cow<'a, Workbook> {
    let whole = if opts.all_sheets { gridcraft_xlsx::with_chart_sheets(wb) } else { None };
    whole.map_or(Cow::Borrowed(wb), Cow::Owned)
}

/// The chart sheet that sheet `si` of a [`printed_workbook`] is.
fn chart_sheet(wb: &Workbook, si: usize) -> Option<&gridcraft_model::PreservedSheet> {
    let sheet = wb.sheet(si).filter(|s| s.cells.is_empty() && s.charts.len() == 1)?;
    wb.preserved.as_deref()?.sheets.iter().find(|p| p.name == sheet.name)
}

/// Paginates one sheet.
pub fn layout_sheet(wb: &Workbook, si: usize, opts: &PrintOptions, range_override: Option<RangeRef>) -> Option<SheetLayout> {
    let sh = wb.sheet(si)?;
    let st = sh.print.clone();
    let (mut pw, mut ph) = paper_size(&st.paper);
    if st.orientation == Orientation::Landscape {
        std::mem::swap(&mut pw, &mut ph);
    }
    let inch = |i: usize| st.margins.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.5).clamp(0.0, 20.0) * 72.0;
    let mut margins = [inch(0), inch(1), inch(2), inch(3), inch(4), inch(5)];
    // Keep at least an inch of printable space.
    for (a, b, total) in [(0usize, 1usize, pw), (2, 3, ph)] {
        let sum = margins[a] + margins[b];
        if total - sum < 72.0 {
            let f = ((total - 72.0).max(0.0)) / sum.max(1.0);
            margins[a] *= f;
            margins[b] *= f;
        }
    }
    let area = match range_override {
        // One page with the chart, which is as large as it.
        _ if chart_sheet(wb, si).is_some() => RangeRef::cell(CellRef::new(0, 0)),
        Some(r) => trim_full(wb, sh, r),
        None => print_range(wb, sh).map(|r| grow_for_overflow(wb, si, sh, r)).unwrap_or(RangeRef::cell(CellRef::new(0, 0))),
    };
    // A print area from a file or JSON can name coordinates past the grid; pagination walks every
    // line of the area (zero-height rows never fill a band), so it is held to the grid first.
    let area = RangeRef::new(
        CellRef::new(area.start.row.min(MAX_ROWS - 1), area.start.col.min(MAX_COLS - 1)),
        CellRef::new(area.end.row.min(MAX_ROWS - 1), area.end.col.min(MAX_COLS - 1)),
    );
    let title_rows = title_span(st.title_rows, MAX_ROWS);
    let title_cols = title_span(st.title_cols, MAX_COLS);
    let digits = format!("{}", area.end.row + 1).len() as f32;
    let (heading_w, heading_h) = if st.headings { (10.0 + 7.0 * digits, sh.default_row_height.clamp(10.0, 60.0)) } else { (0.0, 0.0) };
    let fit = match opts.fit_to_page {
        Some(true) => Some((1u16, 1u16)),
        Some(false) => None,
        None => st.fit_to.filter(|(w, h)| *w > 0 || *h > 0),
    };
    let mut lay = SheetLayout {
        sheet: si,
        settings: st.clone(),
        page_w: pw,
        page_h: ph,
        margins,
        scale: (st.scale.clamp(10, 400) as f32) / 100.0,
        stretch: wb.print_stretch(),
        area,
        row_bands: vec![],
        col_bands: vec![],
        pages: vec![],
        title_rows,
        title_cols,
        heading_w,
        heading_h,
        manual_breaks: fit.is_none(),
    };
    let paginate = |lay: &mut SheetLayout, manual: bool| {
        lay.manual_breaks = manual;
        (lay.row_bands, lay.col_bands) = split_bands(sh, lay, MAX_PAGES);
        lay.pages = page_sequence(lay.row_bands.len(), lay.col_bands.len(), lay.settings.page_order, MAX_PAGES);
    };
    match fit {
        Some((fw, fh)) => {
            let total_w: f32 = (area.start.col..=area.end.col).map(|c| sh.col_width(c)).sum::<f32>() * lay.stretch + heading_w;
            let total_h: f32 = if area.height() > 200_000 {
                f32::INFINITY
            } else {
                (area.start.row..=area.end.row).map(|r| sh.row_height(r)).sum::<f32>() + heading_h
            };
            let (aw, ah) = lay.avail();
            let sw = if fw > 0 { aw * fw as f32 / (total_w * PX_TO_PT).max(1.0) } else { f32::INFINITY };
            let sh_ = if fh > 0 { ah * fh as f32 / (total_h * PX_TO_PT).max(1.0) } else { f32::INFINITY };
            // Excel scales by whole percents.
            let whole = |scale: f32| ((scale * 100.0 + 0.001).floor() / 100.0).clamp(0.1, 1.0);
            lay.scale = whole(sw.min(sh_).min(1.0));
            for _ in 0..40 {
                paginate(&mut lay, false);
                let ok_w = fw == 0 || lay.col_bands.len() <= fw as usize;
                let ok_h = fh == 0 || lay.row_bands.len() <= fh as usize;
                if (ok_w && ok_h) || lay.scale <= 0.1 {
                    break;
                }
                lay.scale = whole((lay.scale - 0.01).min(lay.scale * 0.97));
            }
        }
        None => paginate(&mut lay, true),
    }
    Some(lay)
}

/// The pages of a sheet `rows` pages tall and `cols` pages wide as (row band, column band), in
/// print order, at most `cap` of them: down each column of pages, then over to the next (Excel's
/// default), or over each row of pages, then down to the next.
pub(crate) fn page_sequence(rows: usize, cols: usize, order: PageOrder, cap: usize) -> Vec<(usize, usize)> {
    let (outer, inner) = match order {
        PageOrder::DownThenOver => (cols, rows),
        PageOrder::OverThenDown => (rows, cols),
    };
    (0..outer)
        .flat_map(|o| {
            (0..inner).map(move |i| match order {
                PageOrder::DownThenOver => (i, o),
                PageOrder::OverThenDown => (o, i),
            })
        })
        .take(cap)
        .collect()
}

/// Inclusive-start/end index spans of the pages along one axis.
pub type Bands = Vec<(u32, u32)>;

/// Splits a layout's area into row and column bands that fit its pages (at most `cap` of each),
/// honouring manual breaks (when `lay.manual_breaks`), print headings and repeated titles. The
/// one pagination rule shared by printing, PDF export, Page Break Preview and Page Layout view.
pub(crate) fn split_bands(sh: &Sheet, lay: &SheetLayout, cap: usize) -> (Bands, Bands) {
    let k = lay.k();
    let (aw, ah) = lay.avail();
    let (aw, ah) = (aw / k, ah / k);
    let st = &lay.settings;
    let mut rb: Vec<u32> = if lay.manual_breaks { st.row_breaks.clone() } else { vec![] };
    let mut cb: Vec<u32> = if lay.manual_breaks { st.col_breaks.clone() } else { vec![] };
    rb.sort_unstable();
    cb.sort_unstable();
    let (title_rows, title_cols) = (lay.title_rows, lay.title_cols);
    let title_h = |start: u32| -> f32 {
        match title_rows {
            Some((a, b)) if a < start => (a..=b.min(start - 1)).map(|r| sh.row_height(r)).sum(),
            _ => 0.0,
        }
    };
    let title_w = |start: u32| -> f32 {
        match title_cols {
            Some((a, b)) if a < start => (a..=b.min(start - 1)).map(|c| sh.col_width(c)).sum(),
            _ => 0.0,
        }
    };
    let area = lay.area;
    let rows = bands(area.start.row, area.end.row, |r| sh.row_height(r), |start| (ah - lay.heading_h - title_h(start)).max(1.0), &rb, cap);
    let cols =
        bands(area.start.col, area.end.col, |c| sh.col_width(c), |start| ((aw - lay.heading_w) / lay.stretch - title_w(start)).max(1.0), &cb, cap);
    (rows, cols)
}

/// Page bands for the grid's editing overlay, extending only the last printed bands to their
/// actual printable capacity. The original layout, print area, scale and page sequence stay intact.
pub fn page_break_bands(sh: &Sheet, lay: &SheetLayout) -> (Bands, Bands) {
    let (Some(row), Some(col)) = (lay.row_bands.last(), lay.col_bands.last()) else { return (Vec::new(), Vec::new()) };
    let mut tail = lay.clone();
    tail.area = RangeRef::new(CellRef::new(row.0, col.0), CellRef::new(MAX_ROWS - 1, MAX_COLS - 1));
    let (rows, cols) = split_bands(sh, &tail, 1);
    let mut out_rows = lay.row_bands.clone();
    let mut out_cols = lay.col_bands.clone();
    if let (Some(last), Some(extended)) = (out_rows.last_mut(), rows.first()) {
        *last = *extended;
    }
    if let (Some(last), Some(extended)) = (out_cols.last_mut(), cols.first()) {
        *last = *extended;
    }
    (out_rows, out_cols)
}

/// Lays out every sheet a print command covers.
///
/// Chart sheets print where they are among the others when `wb` has them ([`printed_workbook`]).
pub fn layouts(wb: &Workbook, opts: &PrintOptions) -> Vec<SheetLayout> {
    let mut out = Vec::new();
    let mut pages = 0usize;
    let sheets: Vec<usize> = if opts.all_sheets {
        let mut visible: Vec<usize> = (0..wb.sheets.len()).filter(|i| wb.sheet(*i).is_some_and(|s| s.visibility == Visibility::Visible)).collect();
        // A chart sheet goes before the sheet that follows it.
        visible.sort_by_key(|i| chart_sheet(wb, *i).map_or((*i, 1), |s| (s.before, 0)));
        // Sheets left out of workbook printing are skipped, unless that would leave none. A range
        // given for the active sheet is asked for explicitly, so that sheet prints regardless.
        if visible.iter().all(|i| wb.sheet(*i).is_some_and(|s| s.print.excluded)) {
            visible
        } else {
            let keep = |i: usize| (i == wb.active_sheet() && !opts.ranges.is_empty()) || wb.sheet(i).is_some_and(|s| !s.print.excluded);
            visible.into_iter().filter(|i| keep(*i)).collect()
        }
    } else {
        vec![wb.active_sheet()]
    };
    // When every sheet is empty, one blank page: the active sheet's if it would print, else the
    // first sheet that would (never one left out of workbook printing).
    let fallback = if sheets.contains(&wb.active_sheet()) { wb.active_sheet() } else { sheets.first().copied().unwrap_or(wb.active_sheet()) };
    for si in sheets {
        if pages >= MAX_PAGES {
            break;
        }
        let several = if si == wb.active_sheet() && !opts.ranges.is_empty() { opts.ranges.clone() } else { print_areas(wb, si) };
        let areas: Vec<Option<RangeRef>> = if several.is_empty() { vec![None] } else { several.into_iter().map(Some).collect() };
        if opts.all_sheets && areas == [None] && wb.sheet(si).is_some_and(|s| print_range(wb, s).is_none()) {
            continue;
        }
        for ovr in areas {
            if pages >= MAX_PAGES {
                break;
            }
            if let Some(mut l) = layout_sheet(wb, si, opts, ovr) {
                l.pages.truncate(MAX_PAGES - pages);
                pages += l.pages.len();
                out.push(l);
            }
        }
    }
    if out.is_empty() && opts.all_sheets {
        out.extend(layout_sheet(wb, fallback, opts, None));
    }
    out
}

/// Segments of a page along one axis: repeated titles (before the band) then the band.
pub(super) fn segments(titles: Option<(u32, u32)>, band: (u32, u32)) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    if let Some((a, b)) = titles
        && a < band.0
    {
        v.push((a, b.min(band.0 - 1)));
    }
    v.push(band);
    v
}

pub(super) fn seg_size(sh: &Sheet, seg: (u32, u32), rows: bool) -> f32 {
    if rows { (seg.0..=seg.1).map(|r| sh.row_height(r)).sum() } else { (seg.0..=seg.1).map(|c| sh.col_width(c)).sum() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_print_area_past_the_grid_is_held_to_the_grid() {
        let mut wb = Workbook::new();
        let sh = wb.sheet_mut(0).unwrap();
        sh.default_row_height = 0.0;
        sh.print.print_area = Some(RangeRef { start: CellRef::new(0, 0), end: CellRef::new(u32::MAX, u32::MAX) });
        let lay = layout_sheet(&wb, 0, &PrintOptions::default(), None).unwrap();
        assert_eq!((lay.area.end.row, lay.area.end.col), (MAX_ROWS - 1, MAX_COLS - 1));
        assert!(lay.pages.len() <= MAX_PAGES);
    }

    /// A chart sheet fills one page, before the sheet that follows it in its file.
    #[test]
    fn chart_sheets_print_in_their_place() {
        let mut wb = Workbook::new();
        wb.sheet_mut(0).unwrap().set_value(CellRef::new(0, 0), Value::Number(1.0));
        let chart = r#"{"id":1,"kind":"Line","anchor":{"cell":{"row":0,"col":0},"dx":0,"dy":0,"width":900,"height":600},"title":null,"series":[],"legend":"None","data_labels":false,"gridlines":false,"style":2,"x_title":null,"y_title":null,"source":null,"by_rows":false}"#;
        let mut own = Sheet::new("Chart1");
        own.charts.push(serde_json::from_str(chart).unwrap());
        wb.sheets.push(std::sync::Arc::new(own));
        let kept = gridcraft_model::PreservedSheet { name: "Chart1".into(), before: 0, ..Default::default() };
        wb.preserved = Some(std::sync::Arc::new(gridcraft_model::Preserved { sheets: vec![kept], ..Default::default() }));
        let all = layouts(&wb, &PrintOptions { all_sheets: true, ..Default::default() });
        assert_eq!(all.iter().map(|l| (l.sheet, l.pages.len())).collect::<Vec<_>>(), [(1, 1), (0, 1)]);
        assert_eq!(all[0].area, RangeRef::cell(CellRef::new(0, 0)));
    }
}
