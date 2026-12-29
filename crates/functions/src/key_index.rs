//! The lookup column (or row) of a table many formulas search, kept so that each of them doesn't
//! read it from the start.

use std::cell::OnceCell;
use std::hash::{Hash, Hasher};

use gridcraft_core::{Array, Value};

use crate::criteria::{has_wildcards, lookup_equal};

/// The first column or row of a table, and where each value is in it.
#[derive(Debug)]
pub struct KeyIndex {
    keys: Vec<Value>,
    /// The hash of each number and text with its position, sorted. Values that compare equal have
    /// the same hash; those with the same hash are compared.
    places: OnceCell<Vec<(u64, usize)>>,
}

impl KeyIndex {
    /// The first column of `table`, or its first row.
    pub fn new(table: &Array, vertical: bool) -> KeyIndex {
        let len = if vertical { table.rows } else { table.cols };
        let at = |i: usize| if vertical { table.get(i, 0) } else { table.get(0, i) };
        KeyIndex { keys: (0..len).map(|i| at(i).cloned().unwrap_or_default()).collect(), places: OnceCell::new() }
    }

    pub(crate) fn keys(&self) -> &[Value] {
        &self.keys
    }

    /// The first key that equals `x`, as a search from the start finds it.
    pub(crate) fn first(&self, x: &Value, wild: bool) -> Option<usize> {
        let wild = wild && matches!(x, Value::Text(t) if has_wildcards(t));
        let Some(hash) = hash_of(x).filter(|_| !wild) else {
            return self.keys.iter().position(|v| lookup_equal(x, v, wild));
        };
        let places = self.places.get_or_init(|| {
            let mut places: Vec<(u64, usize)> = self.keys.iter().enumerate().filter_map(|(i, v)| Some((hash_of(v)?, i))).collect();
            places.sort_unstable();
            places
        });
        let from = places.partition_point(|p| p.0 < hash);
        let same = places.get(from..)?.iter().take_while(|p| p.0 == hash);
        same.map(|p| p.1).find(|i| self.keys.get(*i).is_some_and(|v| lookup_equal(x, v, false)))
    }
}

/// `None` for the types that are searched for from the start.
fn hash_of(v: &Value) -> Option<u64> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match v {
        // Zero and minus zero are equal.
        Value::Number(n) => (n + 0.0).to_bits().hash(&mut h),
        // `compare_text` tells texts with the same lowercase apart at no level.
        Value::Text(t) => t.chars().flat_map(char::to_lowercase).for_each(|c| c.hash(&mut h)),
        _ => return None,
    }
    Some(h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_search_from_the_start_finds() {
        let texts = ["b", "B", "straße", "STRASSE", "é", "e\u{301}", "E", "a\u{ad}b", "ab", "İ", "i", "", "10", "~x", "x*"];
        let mut keys: Vec<Value> = texts.iter().map(|t| Value::from(*t)).collect();
        keys.extend([0.0, -0.0, 10.0, 0.1 + 0.2, 0.3, 10.0, f64::NAN].map(Value::Number));
        keys.extend([Value::Empty, Value::Bool(true), Value::Bool(false)]);
        let table = Array::column(keys.iter().rev().chain(&keys).cloned().collect());
        let index = KeyIndex::new(&table, true);
        for x in keys.iter().chain([&Value::from("none"), &Value::Number(11.0), &Value::from("?")]) {
            for wild in [false, true] {
                let pattern = wild && matches!(x, Value::Text(t) if has_wildcards(t));
                assert_eq!(index.first(x, wild), table.data.iter().position(|v| lookup_equal(x, v, pattern)), "{x:?}");
            }
        }
    }
}
