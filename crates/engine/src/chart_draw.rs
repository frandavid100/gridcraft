//! A chart as it is shown: with the look its file gives it, or from the model once it is edited.

use gridcraft_chart::{Measure, Prim};
use gridcraft_model::chart_look::GroupKind;
use gridcraft_model::{Chart, Workbook};

/// Bars past which only the merged drawing is fast enough.
const MOST_BARS: usize = 20_000;

/// Draws `chart` of sheet `sheet` in a box of `size` at the origin.
pub fn chart_prims(wb: &Workbook, sheet: usize, chart: &Chart, size: (f32, f32), measure: &dyn Measure) -> Vec<Prim> {
    let mut data = gridcraft_chart::resolve(wb, sheet, chart);
    if let Some(look) = wb.sheet(sheet).and_then(|sh| gridcraft_xlsx::chart_look(wb, sh, chart)) {
        let bars = look.groups.iter().filter(|g| matches!(g.kind, GroupKind::Column | GroupKind::Bar)).flat_map(|g| &g.series);
        let bars: usize = bars.filter_map(|i| data.series.get(*i)).map(|s| s.values.len()).sum();
        if bars <= MOST_BARS {
            let more = gridcraft_chart::resolve_look(wb, sheet, chart, &look, &mut data);
            return gridcraft_chart::render_look(chart, &data, &look, &more, size, measure);
        }
    }
    gridcraft_chart::render(chart, &data, size.0, size.1, measure)
}

/// The typeface of a chart's text.
pub fn chart_font(wb: &Workbook, sheet: usize, chart: &Chart) -> String {
    let own = wb.sheet(sheet).and_then(|sh| gridcraft_xlsx::chart_look(wb, sh, chart)).and_then(|l| l.font.clone());
    own.unwrap_or_else(|| wb.theme.minor_font.clone())
}
