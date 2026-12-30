//! The axis of the categories: which place each point has, and the labels.

use gridcraft_core::DateSystem;
use gridcraft_core::date::{datetime_from_serial, serial_from_ymd};
use gridcraft_model::chart_look::{AxisLook, Crossing, DateUnit};

use super::super::frame::level_groups;
use super::super::legend::cat_label;
use super::super::{ChartData, Fmt};
use crate::LookData;

/// Most places of an axis of dates.
const MOST_SLOTS: i64 = 100_000;

pub(super) struct Cats {
    pub(super) slots: usize,
    /// Values stand on the marks, not between them.
    mid: bool,
    pub(super) reversed: bool,
    /// The place of each point; empty when it is its own number.
    places: Vec<Option<f64>>,
    /// Labels and the place of each.
    pub(super) marks: Vec<(f64, String)>,
    /// Labels already apart as the file says.
    pub(super) spaced: bool,
    /// Outer levels of labels, nearest first: the places where each group starts and ends.
    pub(super) levels: Vec<Vec<(f64, f64, String)>>,
}

/// Days, months or years from the start of the calendar.
fn count(serial: f64, unit: DateUnit) -> Option<i64> {
    let d = datetime_from_serial(DateSystem::D1900, serial)?;
    let months = i64::from(d.year) * 12 + i64::from(d.month) - 1;
    Some(match unit {
        DateUnit::Days => serial.floor() as i64,
        DateUnit::Months => months,
        DateUnit::Years => i64::from(d.year),
    })
}

fn later(serial: f64, by: i64, unit: DateUnit) -> Option<f64> {
    if unit == DateUnit::Days {
        return Some(serial.floor() + by as f64);
    }
    let d = datetime_from_serial(DateSystem::D1900, serial)?;
    let months = i64::from(d.year) * 12 + i64::from(d.month) - 1 + by * if unit == DateUnit::Years { 12 } else { 1 };
    (1..=i64::from(d.day)).rev().take(4).find_map(|day| serial_from_ymd(DateSystem::D1900, months.div_euclid(12), months.rem_euclid(12) + 1, day))
}

impl Cats {
    pub(super) fn new(data: &ChartData, more: &LookData, look: &AxisLook, n: usize, mid: bool) -> Cats {
        let format = Fmt::new(look.format.as_deref().unwrap_or(&more.cat_format));
        if let Some(unit) = look.dates
            && let Some(cats) = Cats::dates(more, look, n, unit, &format)
        {
            return Cats { mid, ..cats };
        }
        let label = |j: usize| match (&look.format, more.cat_numbers.get(j).copied().flatten()) {
            (Some(_), Some(v)) => format.format(v, None),
            _ if j < data.categories.len() || data.categories.is_empty() => cat_label(data, j).into_owned(),
            _ => String::new(),
        };
        let levels = data
            .category_levels
            .iter()
            .map(|l| {
                let name = |j: usize| l.get(j).cloned().unwrap_or_default();
                level_groups(l, n).into_iter().map(|(a, b)| (a as f64, b as f64, name(a))).collect()
            })
            .collect();
        Cats {
            slots: n.max(1),
            mid,
            reversed: look.reversed,
            places: vec![],
            marks: (0..n).map(|j| (j as f64, label(j))).collect(),
            spaced: false,
            levels,
        }
    }

    fn dates(more: &LookData, look: &AxisLook, n: usize, unit: Option<DateUnit>, format: &Fmt) -> Option<Cats> {
        let given: Vec<f64> = more.cat_numbers.iter().take(n).copied().flatten().collect();
        let first = look.min.unwrap_or_else(|| given.iter().copied().fold(f64::INFINITY, f64::min));
        let last = look.max.unwrap_or_else(|| given.iter().copied().fold(f64::NEG_INFINITY, f64::max));
        if given.is_empty() || !(first.is_finite() && last >= first) {
            return None;
        }
        let unit = unit.unwrap_or_else(|| {
            let mut sorted = given.clone();
            sorted.sort_by(f64::total_cmp);
            let gap = sorted.windows(2).filter_map(|w| Some(w.get(1)? - w.first()?)).filter(|g| *g > 0.0).fold(f64::INFINITY, f64::min);
            if gap >= 365.0 {
                DateUnit::Years
            } else if gap >= 28.0 {
                DateUnit::Months
            } else {
                DateUnit::Days
            }
        });
        let base = count(first, unit)?;
        let slots = count(last, unit)?.checked_sub(base)?.checked_add(1)?;
        if !(1..=MOST_SLOTS).contains(&slots) {
            return None;
        }
        let place = |v: f64| count(v, unit).map(|c| (c - base) as f64);
        let (by, step) = (look.major.map_or(1, |m| m.round().clamp(1.0, 1e6) as i64), look.major_unit.unwrap_or(unit));
        let marks = (0..slots)
            .map_while(|i| {
                let v = later(first, i.checked_mul(by)?, step)?;
                let at = place(v)?;
                (at < slots as f64).then(|| (at, format.format(v, None)))
            })
            .collect();
        Some(Cats {
            slots: usize::try_from(slots).ok()?,
            mid: false,
            reversed: look.reversed,
            places: (0..n).map(|j| more.cat_numbers.get(j).copied().flatten().and_then(place)).collect(),
            marks,
            spaced: look.major.is_some(),
            levels: vec![],
        })
    }

    /// Where the middle of a place is along the axis, from 0 to 1.
    pub(super) fn at(&self, place: f64) -> f64 {
        let n = self.slots as f64;
        let t = if self.mid && self.slots > 1 { place / (n - 1.0) } else { (place + 0.5) / n };
        if self.reversed { 1.0 - t } else { t }
    }

    /// Where the border before a place is.
    pub(super) fn border(&self, place: f64) -> f64 {
        let n = self.slots as f64;
        let t = if self.mid && self.slots > 1 { (place / (n - 1.0)).min(1.0) } else { place / n };
        if self.reversed { 1.0 - t } else { t }
    }

    pub(super) fn point(&self, j: usize) -> Option<f64> {
        let place = if self.places.is_empty() { j as f64 } else { self.places.get(j).copied().flatten()? };
        (place >= 0.0 && place < self.slots as f64).then(|| self.at(place))
    }

    pub(super) fn crossing(&self, c: Crossing) -> f64 {
        match c {
            Crossing::Zero | Crossing::Min => self.border(0.0),
            Crossing::Max => self.border(self.slots as f64),
            Crossing::At(v) => self.border((v - 1.0).clamp(0.0, self.slots as f64)),
        }
    }
}
