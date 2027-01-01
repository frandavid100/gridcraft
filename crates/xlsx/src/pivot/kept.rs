//! The original parts of modelled PivotTables, written back while the model still has them as they
//! were read. What the model doesn't hold (item order, conditional formats, grouping, the items a
//! slicer names by position…) stays then. A PivotTable can have moved and its source can have
//! another place or name: those are updated in the parts. A cache whose source has other values
//! than when it was read is refreshed on open.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{PivotFunc, PivotTable, PreservedPart, PreservedPivot, Workbook};

use super::MAX_SOURCE_CELLS;
use super::write::{Source, resolve_source};
use crate::package::normalize;
use crate::passthrough::{edit, set};

/// Digests of the values of source ranges, each computed once.
#[derive(Default)]
struct Digests(HashMap<(usize, RangeRef), Option<u64>>);

impl Digests {
    /// The digest of the source of `pt`, a PivotTable of sheet `si`.
    fn of(&mut self, wb: &Workbook, si: usize, pt: &PivotTable) -> Option<u64> {
        let Source { sheet, range, .. } = resolve_source(wb, &pt.source, si, 0)?;
        *self.0.entry((sheet, range)).or_insert_with(|| {
            if range.count() > MAX_SOURCE_CELLS {
                return None;
            }
            let sheet = wb.sheet(sheet)?;
            let mut h = DefaultHasher::new();
            (range.end.row - range.start.row, range.end.col - range.start.col).hash(&mut h);
            for row in range.start.row..=range.end.row {
                for col in range.start.col..=range.end.col {
                    match sheet.value(CellRef::new(row, col)).scalar() {
                        Value::Empty | Value::Array(_) => 0u8.hash(&mut h),
                        Value::Number(n) => (1u8, n.to_bits()).hash(&mut h),
                        Value::Text(t) => (2u8, &*t).hash(&mut h),
                        Value::Bool(b) => (3u8, b).hash(&mut h),
                        Value::Error(e) => (4u8, e.to_string()).hash(&mut h),
                    }
                }
            }
            Some(h.finish())
        })
    }
}

/// After a read: notes the values each kept PivotTable's cache was made from.
pub fn note_sources(wb: &mut Workbook) {
    let mut digests = Digests::default();
    for si in 0..wb.sheets.len() {
        let Some(p) = wb.sheet(si).and_then(|s| s.preserved.as_deref()).filter(|p| !p.pivots.is_empty()) else { continue };
        let found: Vec<Option<u64>> = p.pivots.iter().map(|k| digests.of(wb, si, &k.table)).collect();
        if let Some(p) = wb.sheet_mut(si).and_then(|s| s.preserved.as_mut()) {
            for (k, source) in Arc::make_mut(p).pivots.iter_mut().zip(found) {
                k.source = source;
            }
        }
    }
}

/// What a save changes in a kept cache definition.
#[derive(Clone, Debug, Default, PartialEq)]
struct CacheChange {
    /// The source's new place or name, as the attributes of `<worksheetSource>`.
    source: Option<Vec<(&'static str, String)>>,
    refresh: bool,
}

/// The PivotTables of a workbook that a save writes from their original parts.
#[derive(Default)]
pub struct KeptPivots {
    /// By sheet and place among its PivotTables: the definition part to write.
    tables: HashMap<(usize, usize), PreservedPart>,
    /// By normalized name of the cache part.
    caches: BTreeMap<String, CacheChange>,
}

impl KeptPivots {
    /// Compares the PivotTables of `wb` with those read.
    pub fn new(wb: &Workbook) -> KeptPivots {
        let mut out = KeptPivots::default();
        let mut digests = Digests::default();
        let has = |cache: &str| wb.preserved.as_deref().is_some_and(|p| p.parts.iter().any(|q| normalize(&q.name) == cache));
        for (si, sheet) in wb.sheets.iter().enumerate() {
            let Some(p) = sheet.preserved.as_deref() else { continue };
            for (i, pt) in sheet.pivots.iter().enumerate() {
                let Some(k) = p.pivots.iter().find(|k| k.table.id == pt.id) else { continue };
                // One that changed can't be written from the model without its source: better as it
                // was than lost.
                if !same_report(k, pt) && resolve_source(wb, &pt.source, si, 0).is_some() {
                    continue;
                }
                let cache = normalize(&k.cache);
                if !has(&cache) {
                    continue;
                }
                let change = cache_change(wb, si, pt, k, &mut digests);
                // PivotTables that share a cache have one source: one that got another is written
                // from the model.
                match out.caches.get_mut(&cache) {
                    Some(c) if c.source != change.source => continue,
                    Some(c) => c.refresh |= change.refresh,
                    None => {
                        out.caches.insert(cache, change);
                    }
                }
                if let Some(part) = moved(k, pt) {
                    out.tables.insert((si, i), part);
                }
            }
        }
        out
    }

    /// The definition part of PivotTable `i` of sheet `si`, when it is written from the original.
    pub fn table(&self, si: usize, i: usize) -> Option<&PreservedPart> {
        self.tables.get(&(si, i))
    }

    /// Whether one of them uses the cache part of this normalized name.
    pub fn uses(&self, cache: &str) -> bool {
        self.caches.contains_key(cache)
    }

    /// The cache definition part `part` as it has to be written.
    pub fn cache(&self, part: &PreservedPart) -> PreservedPart {
        let mut out = part.clone();
        let Some(change) = self.caches.get(&normalize(&part.name)).filter(|c| **c != CacheChange::default()) else { return out };
        let data = edit(&part.data, &mut |name, attrs| {
            match (name, &change.source) {
                ("pivotCacheDefinition", _) if change.refresh => set(attrs, "refreshOnLoad", "1"),
                ("worksheetSource", Some(source)) => {
                    attrs.retain(|(k, _)| !matches!(k.as_str(), "ref" | "sheet" | "name"));
                    source.iter().for_each(|(k, v)| set(attrs, k, v));
                }
                _ => {}
            }
            true
        });
        if let Some(data) = data {
            out.data = data.into();
        }
        out
    }
}

/// Whether the report still has the definition that was read; only its place and its source can
/// be others.
pub(super) fn same_report(k: &PreservedPivot, pt: &PivotTable) -> bool {
    let read = &k.table;
    *read == PivotTable { anchor: read.anchor, last_range: read.last_range, source: read.source.clone(), ..pt.clone() }
}

fn cache_change(wb: &Workbook, si: usize, pt: &PivotTable, k: &PreservedPivot, digests: &mut Digests) -> CacheChange {
    // A source that is gone can't be refreshed: the PivotTable keeps showing what it has.
    let Some(source) = resolve_source(wb, &pt.source, si, 0) else { return CacheChange::default() };
    let size = |pt: &PivotTable| pt.last_range.map(|r| (r.end.row - r.start.row, r.end.col - r.start.col));
    let stale = digests.of(wb, si, pt) != k.source || size(pt) != size(&k.table);
    CacheChange {
        source: (pt.source != k.table.source).then_some(source.attrs),
        // See `PivotWriter::add_sheet`: a refresh would lose GridCraft's distinct counts.
        refresh: stale && !pt.values.iter().any(|v| v.func == PivotFunc::DistinctCount),
    }
}

/// The definition part with the report's place now.
fn moved(k: &PreservedPivot, pt: &PivotTable) -> Option<PreservedPart> {
    let mut part = k.part.clone();
    if pt.anchor == k.table.anchor && pt.last_range == k.table.last_range {
        return Some(part);
    }
    let place = RangeRef::new(pt.anchor, pt.last_range?.end).a1();
    part.data = edit(&part.data, &mut |name, attrs| {
        if name == "location" {
            set(attrs, "ref", &place);
        }
        true
    })?
    .into();
    Some(part)
}
