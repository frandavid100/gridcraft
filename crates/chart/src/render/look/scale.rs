//! Value axes: their range, steps and labels.

use gridcraft_model::chart_look::{AxisLook, Crossing};

use super::super::Fmt;

/// Most marks of an axis.
const MOST_TICKS: usize = 400;

pub(super) struct ValueScale {
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) step: f64,
    log: Option<f64>,
    pub(super) reversed: bool,
    unit: f64,
    format: Fmt,
}

/// The values an axis has to show.
#[derive(Clone, Copy)]
pub(super) struct Span {
    pub(super) lo: f64,
    pub(super) hi: f64,
    /// Values stand on zero.
    pub(super) from_zero: bool,
    /// Parts of a whole.
    pub(super) percent: bool,
}

/// The smallest 1, 2 or 5 times a power of ten that is at least `v`.
fn round_up(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * p).find(|s| *s >= v * (1.0 - 1e-9)).unwrap_or(10.0 * p)
}

impl ValueScale {
    /// The scale of `look` for the values of `span`, with no more than `most` steps where the
    /// application chooses them.
    pub(super) fn new(look: &AxisLook, span: Span, format: &str, most: f64) -> ValueScale {
        let own = look.format.as_deref();
        let format = Fmt::new(own.unwrap_or(if span.percent { "0%" } else { format }));
        let base = ValueScale { min: 0.0, max: 1.0, step: 0.2, log: None, reversed: look.reversed, unit: look.unit.unwrap_or(1.0), format };
        match look.log {
            Some(log) => base.logarithmic(look, span, log),
            None => base.linear(look, span, most),
        }
    }

    fn logarithmic(self, look: &AxisLook, span: Span, log: f64) -> ValueScale {
        let power = |v: f64, up: bool| {
            let e = v.max(1e-300).log(log);
            log.powf(if up { (e - 1e-9).ceil() } else { (e + 1e-9).floor() })
        };
        let min = look.min.filter(|v| *v > 0.0).unwrap_or_else(|| power(if span.lo > 0.0 { span.lo } else { 1.0 }, false));
        let max = look.max.filter(|v| *v > min).unwrap_or_else(|| power(span.hi.max(min), true)).max(min * log);
        ValueScale { min, max, step: log, log: Some(log), ..self }
    }

    /// As Excel chooses it: a twentieth of the range above the values, and zero unless they are
    /// all close together and far from it.
    fn linear(self, look: &AxisLook, span: Span, most: f64) -> ValueScale {
        let (mut lo, mut hi) = (span.lo, span.hi);
        if span.percent {
            (lo, hi) = (if lo < 0.0 { -1.0 } else { 0.0 }, if hi > 0.0 { 1.0 } else { 0.0 });
        } else {
            let far = |near: f64, end: f64| (end - near).abs() <= end.abs() / 6.0 && end != near && !span.from_zero;
            let range = hi - lo;
            if lo >= 0.0 {
                lo = if far(lo, hi) { lo - range / 2.0 } else { 0.0 };
                hi += (hi - if lo > 0.0 { span.lo } else { 0.0 }) / 20.0;
            } else if hi <= 0.0 {
                hi = if far(hi, lo) { hi + range / 2.0 } else { 0.0 };
                lo -= (if hi < 0.0 { span.hi } else { 0.0 } - lo) / 20.0;
            } else {
                (lo, hi) = (lo - range / 20.0, hi + range / 20.0);
            }
        }
        lo = look.min.unwrap_or(lo);
        hi = look.max.unwrap_or(hi);
        if hi <= lo {
            if look.max.is_some() && look.min.is_none() {
                lo = hi - hi.abs().max(1.0);
            } else {
                hi = lo + lo.abs().max(1.0);
            }
        }
        let range = hi - lo;
        if !range.is_finite() || range <= 0.0 {
            return self;
        }
        let step = look.major.unwrap_or_else(|| round_up(range / most.clamp(1.0, 20.0)));
        let min = look.min.unwrap_or_else(|| (lo / step + 1e-9).floor() * step);
        let max = look.max.unwrap_or_else(|| (hi / step - 1e-9).ceil() * step);
        if !(min.is_finite() && max.is_finite()) || max <= min {
            return ValueScale { min: lo, max: hi, step: range, ..self };
        }
        ValueScale { min, max, step, ..self }
    }

    pub(super) fn ticks(&self) -> Vec<f64> {
        let mut out = vec![];
        if self.log.is_some() {
            let mut v = self.min;
            while v <= self.max * (1.0 + 1e-9) && out.len() < MOST_TICKS {
                out.push(v);
                v *= self.step;
            }
            return out;
        }
        let n = ((self.max - self.min) / self.step + 1e-6).floor().clamp(0.0, MOST_TICKS as f64) as usize;
        for i in 0..=n {
            let v = self.min + i as f64 * self.step;
            out.push(if v.abs() < self.step * 1e-9 { 0.0 } else { v });
        }
        out
    }

    /// Where `v` is along the axis: 0 at its start and 1 at its end.
    pub(super) fn at(&self, v: f64) -> f64 {
        let t = match self.log {
            Some(_) if v <= 0.0 => 0.0,
            Some(_) => (v / self.min).ln() / (self.max / self.min).ln(),
            None => (v - self.min) / (self.max - self.min),
        };
        if self.reversed { 1.0 - t } else { t }
    }

    /// The value where the other axis stands.
    pub(super) fn crossing(&self, c: Crossing) -> f64 {
        match c {
            Crossing::Zero => 0f64.clamp(self.min, self.max),
            Crossing::Min => self.min,
            Crossing::Max => self.max,
            Crossing::At(v) => v.clamp(self.min, self.max),
        }
    }

    pub(super) fn text(&self, v: f64) -> String {
        let step = if self.log.is_some() { None } else { Some(self.step / self.unit) };
        self.format.format(v / self.unit, step)
    }
}
