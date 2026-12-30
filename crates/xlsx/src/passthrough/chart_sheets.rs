//! Chart sheets as something to show: they are kept whole and written back, and the workbook of
//! the model doesn't have them.

use std::sync::Arc;

use gridcraft_model::{Anchor, AnchorMode, Orientation, Preserved, PreservedChart, PreservedPart, PreservedSheet, Sheet, Visibility, Workbook};

use super::unplaced;
use super::write::{chart_sheet_usable, reachable};
use crate::package::normalize;
use crate::xml::{El, parse};

const PT_TO_PX: f32 = 4.0 / 3.0;

/// A chart sheet of a file.
pub struct ChartSheet {
    /// How many of the workbook's sheets come before it.
    pub before: usize,
    pub visibility: Visibility,
    /// It by itself, to draw it as any other: its name, how it prints and its chart, as large as
    /// the page leaves. Its cells are empty.
    pub sheet: Sheet,
}

/// The chart sheets of the file `wb` was read from that a save still writes, in order.
pub fn chart_sheets(wb: &Workbook) -> Vec<ChartSheet> {
    let Some(p) = wb.preserved.as_deref() else { return vec![] };
    let mut usable = Default::default();
    p.sheets.iter().filter(|s| chart_sheet_usable(wb, p, s, &mut usable)).filter_map(|s| read(p, s)).collect()
}

/// `wb` with its chart sheets after its own, each a sheet with nothing but the chart, so that they
/// can be printed. `None` when it has none.
pub fn with_chart_sheets(wb: &Workbook) -> Option<Workbook> {
    let own = chart_sheets(wb);
    if own.is_empty() {
        return None;
    }
    let mut out = wb.clone();
    out.sheets.extend(own.into_iter().map(|s| Arc::new(s.sheet)));
    Some(out)
}

fn read(p: &Preserved, s: &PreservedSheet) -> Option<ChartSheet> {
    let part = |name: &str| p.parts.iter().find(|q| normalize(&q.name) == normalize(name));
    let to = |q: &PreservedPart, kind: &str| q.rels.iter().find(|r| r.rel_type.ends_with(kind) && !r.external).cloned();
    let page = part(&p.rels.iter().find(|r| r.id == s.rel_id)?.target)?;
    let drawing = part(&to(page, "/drawing")?.target)?;
    let link = to(drawing, "/chart")?;
    let root = parse(&part(&link.target)?.data).ok()?;
    let (mut chart, _) = crate::chart::read_chart_with_budget(&root, &mut crate::chart::ChartReadBudget::new())?;
    let within = reachable(p, &link);
    let parts = p.parts.iter().filter(|q| within.contains(&normalize(&q.name))).cloned().collect();

    let mut sheet = Sheet::new(s.name.clone());
    sheet.visibility = s.visibility;
    sheet.show_gridlines = false;
    set_page(&parse(&page.data).ok()?, &mut sheet);
    let (w, h) = room(&sheet);
    // The page is one cell.
    (sheet.default_col_width, sheet.default_row_height) = (w, h);
    chart.id = 1;
    chart.anchor = Anchor { width: w, height: h, mode: AnchorMode::Absolute, ..Anchor::default() };
    sheet.preserved = Some(Arc::new(Preserved {
        charts: vec![PreservedChart { id: 1, chart: unplaced(&chart), part: link.target.clone(), parts }],
        ..Preserved::default()
    }));
    sheet.charts.push(chart);
    Some(ChartSheet { before: s.before, visibility: s.visibility, sheet })
}

/// How the page is set up. Without saying it, it lies on its side.
fn set_page(root: &El, sheet: &mut Sheet) {
    let p = &mut sheet.print;
    p.orientation = Orientation::Landscape;
    p.gridlines = false;
    p.fit_to = Some((1, 1));
    if let Some(m) = root.child("pageMargins") {
        for (slot, name) in p.margins.iter_mut().zip(["left", "right", "top", "bottom", "header", "footer"]) {
            if let Some(v) = m.attr_f64(name).filter(|v| v.is_finite()) {
                *slot = v.clamp(0.0, 50.0) as f32;
            }
        }
    }
    if let Some(s) = root.child("pageSetup") {
        if s.attr("orientation") == Some("portrait") {
            p.orientation = Orientation::Portrait;
        }
        if let Some(name) = s.attr_u32("paperSize").and_then(crate::tables::paper_name) {
            p.paper = name.to_string();
        }
    }
    if let Some(hf) = root.child("headerFooter") {
        let text = |name: &str| hf.child(name).map(|e| e.text.chars().take(255).collect()).unwrap_or_default();
        (p.header, p.footer) = (text("oddHeader"), text("oddFooter"));
        (p.even_header, p.even_footer) = (text("evenHeader"), text("evenFooter"));
        (p.first_header, p.first_footer) = (text("firstHeader"), text("firstFooter"));
        p.different_first = hf.flag("differentFirst", false);
        p.different_odd_even = hf.flag("differentOddEven", false);
        p.hf_align_with_margins = hf.flag("alignWithMargins", true);
    }
}

/// What the margins leave of the page, in pixels.
fn room(sheet: &Sheet) -> (f32, f32) {
    let p = &sheet.print;
    let (mut w, mut h) = gridcraft_model::paper::size_pt(&p.paper).unwrap_or((612.0, 792.0));
    if p.orientation == Orientation::Landscape {
        std::mem::swap(&mut w, &mut h);
    }
    let [l, r, t, b, ..] = p.margins.map(|m| m * 72.0);
    ((w - l - r).max(72.0) * PT_TO_PX, (h - t - b).max(72.0) * PT_TO_PX)
}
