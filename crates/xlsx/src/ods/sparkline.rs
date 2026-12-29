//! Sparklines, which LibreOffice keeps in an extension of a sheet's table.

use craft_odf::units::rgb;
use craft_xml::El;
use gridcraft_model::{Color, Sheet, Sparkline, SparklineAxis, SparklineEmpty, SparklineGroup, SparklineKind};

use super::formula::Translator;
use super::{base_cell, range_formula};
use crate::{LeftOut, ReadReport};

pub(super) fn read(parts: &[El], sheet: &mut Sheet, tr: &mut Translator<'_>, report: &mut ReadReport) {
    for g in parts.iter().filter(|e| e.name == "calcext:sparkline-groups").flat_map(|e| e.children("calcext:sparkline-group")) {
        let kind = match g.attr("calcext:type") {
            Some("column") => SparklineKind::Column,
            Some("stacked") => SparklineKind::WinLoss,
            _ => SparklineKind::Line,
        };
        let axis = |kind, manual| match g.attr(kind) {
            Some("group") => SparklineAxis::Group,
            Some("custom") => SparklineAxis::Custom(g.attr(manual).and_then(|v| v.parse().ok()).filter(|v: &f64| v.is_finite())),
            _ => SparklineAxis::Individual,
        };
        let group = SparklineGroup {
            id: sheet.sparklines.len(),
            minimum: Some(axis("calcext:min-axis-type", "calcext:manual-min")),
            maximum: Some(axis("calcext:max-axis-type", "calcext:manual-max")),
            empty: Some(match g.attr("calcext:display-empty-cells-as") {
                Some("gap") => SparklineEmpty::Gap,
                Some("span") => SparklineEmpty::Span,
                _ => SparklineEmpty::Zero,
            }),
            display_hidden: Some(g.attr("calcext:display-hidden") == Some("true")),
        };
        let color = g.attr("calcext:color-series").and_then(rgb).map(Color::Rgb).unwrap_or_default();
        let markers = g.attr("calcext:markers") == Some("true");
        for s in g.children("calcext:sparklines").flat_map(|e| e.children("calcext:sparkline")) {
            let cell = s.attr("calcext:cell-address").and_then(base_cell);
            let source = s.attr("calcext:data-range").and_then(|r| tr.formula(&range_formula(r)).ok());
            match (cell, source) {
                (Some(cell), Some(f)) => {
                    sheet.sparklines.push(Sparkline { cell, source: f.text, kind, color, markers, group: Some(group) });
                }
                _ => report.leave(LeftOut::Sparklines, 1),
            }
        }
    }
}
