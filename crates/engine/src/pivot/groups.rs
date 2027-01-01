//! The fields that group the items of another: each is one more column of the source, with the
//! group of each record.

use std::collections::HashMap;

use gridcraft_core::Value;
use gridcraft_model::{PivotGroupBy, PivotGroups};

use super::Source;

impl Source {
    /// The names of the groups of numbers of the column `col`, in order, when it has them.
    pub(super) fn stretches(&self, col: usize) -> Option<&[String]> {
        self.stretches.get(&col).map(Vec::as_slice)
    }
}

/// What makes two items the same.
#[derive(PartialEq, Eq, Hash)]
enum Key {
    Empty,
    Number(u64),
    Text(String),
    Bool(bool),
    Error(String),
}

fn key(v: &Value) -> Key {
    match v {
        Value::Empty => Key::Empty,
        Value::Number(n) => Key::Number(if *n == 0.0 { 0.0f64 } else { *n }.to_bits()),
        Value::Text(t) => Key::Text(t.to_lowercase()),
        Value::Bool(b) => Key::Bool(*b),
        Value::Error(e) => Key::Error(e.to_string()),
        Value::Array(_) => key(&v.scalar()),
    }
}

/// Adds to `src` a column for each of `groups`.
pub(super) fn add(src: &mut Source, groups: &[PivotGroups]) -> Result<(), String> {
    for g in groups {
        let base = src.col(&g.base).ok_or_else(|| format!("The PivotTable groups the items of \"{}\", which isn't in the source data.", g.base))?;
        if src.headers.iter().any(|h| h.eq_ignore_ascii_case(&g.name)) {
            return Err(format!("The source data has a column with the name of the grouped field \"{}\".", g.name));
        }
        let values = src.rows.iter().map(|r| r.get(base).unwrap_or(&Value::Empty));
        let column: Vec<Value> = match &g.by {
            PivotGroupBy::Items(items) => {
                let of: HashMap<Key, &Value> = items.iter().map(|(item, group)| (key(item), group)).collect();
                values.map(|v| of.get(&key(v)).map_or_else(|| v.clone(), |g| (*g).clone())).collect()
            }
            PivotGroupBy::Numbers { start, end, by, whole, blank } => {
                const NOT_NUMBERS: &str = "The PivotTable groups a field by numbers, and its source data has other values or none.";
                let mut numbers = Vec::with_capacity(src.rows.len());
                for v in values {
                    match v {
                        Value::Number(n) => numbers.push(Some(*n)),
                        Value::Empty => numbers.push(None),
                        _ => return Err(NOT_NUMBERS.into()),
                    }
                }
                let found = || numbers.iter().flatten().copied();
                let start = start.or_else(|| found().reduce(f64::min)).ok_or(NOT_NUMBERS)?;
                let end = end.or_else(|| found().reduce(f64::max)).ok_or(NOT_NUMBERS)?;
                let whole = *whole && [start, end].into_iter().chain(found()).all(|n| n.fract() == 0.0);
                let (names, starts) =
                    PivotGroupBy::stretches(start, end, *by, whole, blank).ok_or("The PivotTable would have too many groups of numbers.")?;
                let past = starts.last().map_or(end, |s| end.max(if s + by > end { (s + by).next_down() } else { end }));
                let place = |n: Option<f64>| match n {
                    None => 0,
                    Some(n) if n > past => names.len() - 1,
                    Some(n) => starts.partition_point(|s| *s <= n),
                };
                let column = numbers.iter().map(|n| names.get(place(*n)).map_or(Value::Empty, |n| Value::text(n.as_str()))).collect();
                src.stretches.insert(src.headers.len(), names);
                column
            }
        };
        for (r, v) in src.rows.iter_mut().zip(column) {
            r.push(v);
        }
        src.headers.push(g.name.clone());
        src.formats.push(src.formats.get(base).cloned().unwrap_or_else(|| "General".into()));
        src.numeric.push(false);
        src.dates.push(false);
        src.grouped.push(base);
    }
    Ok(())
}
