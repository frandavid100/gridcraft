//! Data labels.

use gridcraft_model::chart_look::{ChartLook, LabelLook, LabelPiece, SeriesLook};

use super::super::frame::Bx;
use super::super::legend::cat_label;
use super::super::{ChartData, Fmt};
use super::{Ctx, HAlign, TextLook, VAlign, put, width};

/// Series with more points than this show no labels.
pub(super) const MOST: usize = 500;

/// A label, drawn once everything else is.
pub(super) struct Label {
    pub(super) at: [f32; 2],
    pub(super) lines: Vec<String>,
    pub(super) text: TextLook,
    pub(super) align: (HAlign, VAlign),
    /// How far it was moved, in parts of the chart.
    pub(super) moved: Option<[f32; 2]>,
}

impl Label {
    pub(super) fn draw(self, ctx: &mut Ctx, whole: Bx) {
        let turn = self.text.turn.unwrap_or(0.0);
        let align = if turn == 0.0 { self.align } else { (HAlign::Center, VAlign::Middle) };
        let [x, y] = self.moved.unwrap_or_default();
        let mut at = [self.at[0] + x * whole.w, self.at[1] + y * whole.h];
        if turn != 0.0 {
            // The middle of the turned label, as far as the side it grows to.
            let w = self.lines.iter().map(|l| width(ctx, l, &self.text)).fold(0.0, f32::max);
            let half = (w * turn.to_radians().sin().abs() + self.text.size * turn.to_radians().cos().abs()) / 2.0;
            at[1] += match self.align.1 {
                VAlign::Top => half,
                VAlign::Middle => 0.0,
                VAlign::Bottom => -half,
            };
        }
        put(ctx, at, &self.lines, &self.text, align, turn);
    }
}

/// The label a point has.
pub(super) fn of(look: &SeriesLook, j: usize) -> Option<&LabelLook> {
    match look.point_labels.iter().find(|(at, _)| *at == j) {
        Some((_, own)) => own.as_ref(),
        None => look.labels.as_ref(),
    }
}

/// What it says of point `j` of series `i`; `share` is its part of the total.
pub(super) fn lines(l: &LabelLook, (data, look): (&ChartData, &ChartLook), i: usize, j: usize, share: Option<f64>) -> Vec<String> {
    let Some(s) = data.series.get(i) else { return vec![] };
    let value = || {
        let v = s.values.get(j).copied().flatten()?;
        Some(Fmt::new(l.format.as_deref().unwrap_or(&s.number_format)).format(v, None))
    };
    let range = || look.series.get(i).and_then(|s| s.range.iter().find(|(at, _)| *at == j)).map(|(_, t)| t.clone());
    let percent = || {
        let format = if l.value { None } else { l.format.as_deref().filter(|f| f.contains('%')) };
        share.map(|s| Fmt::new(format.unwrap_or("0%")).format(s, None))
    };
    if let Some(own) = &l.own {
        let text: String = own
            .iter()
            .filter_map(|p| match p {
                LabelPiece::Text(t) => Some(t.clone()),
                LabelPiece::Value => value(),
                LabelPiece::Category => Some(cat_label(data, j).into_owned()),
                LabelPiece::Series => Some(s.name.clone()),
                LabelPiece::Percent => percent(),
                LabelPiece::Range => range(),
            })
            .collect();
        return text.lines().map(str::to_string).collect();
    }
    let mut parts = vec![];
    if l.range {
        parts.extend(range());
    }
    if l.series {
        parts.push(s.name.clone());
    }
    if l.category {
        parts.push(cat_label(data, j).into_owned());
    }
    if l.value {
        parts.extend(value());
    }
    if l.percent {
        parts.extend(percent());
    }
    let separator = l.separator.as_deref().unwrap_or(if share.is_some() { "\n" } else { ", " });
    parts.join(separator).lines().map(str::to_string).collect()
}
