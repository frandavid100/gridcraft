//! The original parts of modelled PivotTables, written back while the model still has them as they
//! were read. What the model doesn't hold (item order, conditional formats, grouping, the items a
//! slicer names by position…) stays then. A PivotTable can have moved and its source can have
//! another place or name: those are updated in the parts. A cache whose source has other values
//! than when it was read is refreshed on open.
//!
//! A PivotTable that was edited gets a definition of its own and, if a slicer filters it, stays on
//! its cache when that has all it needs: a slicer is of one cache, which the PivotTables it filters
//! share.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{PivotFunc, PivotTable, PreservedPart, PreservedPivot, PreservedSlicerCache, SlicerTarget, Workbook};

use super::MAX_SOURCE_CELLS;
use super::same;
use super::write::{Cache, Source, build_cache, resolve_source};
use crate::CellText;
use crate::package::normalize;
use crate::passthrough::{edit, set};
use crate::xml;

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
    /// The edited ones that stay on their cache, by the same: it, its id, and the part they had.
    edited: HashMap<(usize, usize), (Cache, u32, PreservedPart)>,
    /// By normalized name of the cache part.
    caches: BTreeMap<String, CacheChange>,
    /// The items that are chosen now in the slicers where others are, by the name of their cache.
    chosen: HashMap<String, Vec<bool>>,
}

impl KeptPivots {
    /// Compares the PivotTables of `wb` with those read.
    pub fn new(wb: &Workbook, cell_text: CellText) -> KeptPivots {
        let mut out = KeptPivots::default();
        let mut digests = Digests::default();
        let has = |cache: &str| wb.preserved.as_deref().is_some_and(|p| p.parts.iter().any(|q| normalize(&q.name) == cache));
        for (si, sheet) in wb.sheets.iter().enumerate() {
            let Some(p) = sheet.preserved.as_deref() else { continue };
            for (i, pt) in sheet.pivots.iter().enumerate() {
                let Some(k) = p.pivots.iter().find(|k| k.table.id == pt.id) else { continue };
                // One that changed can't be written from the model without its source: better as it
                // was than lost.
                let edited = !same_report(k, pt) && resolve_source(wb, &pt.source, si, 0).is_some();
                let cache = normalize(&k.cache);
                if !has(&cache) {
                    continue;
                }
                let on_cache = if edited { edited_on_cache(wb, si, pt, k, cell_text) } else { None };
                if edited && on_cache.is_none() {
                    continue;
                }
                let mut change = cache_change(wb, si, pt, k, &mut digests);
                // Its definition has no rows and columns: they are made on open.
                change.refresh |= edited;
                // PivotTables that share a cache have one source: one that got another is written
                // from the model.
                match out.caches.get_mut(&cache) {
                    Some(c) if c.source != change.source => continue,
                    Some(c) => c.refresh |= change.refresh,
                    None => {
                        out.caches.insert(cache, change);
                    }
                }
                if let Some((table, chosen)) = on_cache {
                    out.edited.insert((si, i), table);
                    out.chosen.extend(chosen);
                } else if let Some(part) = moved(k, pt) {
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

    /// Whether PivotTable `i` of sheet `si` is written on the cache it had.
    pub fn on_its_cache(&self, si: usize, i: usize) -> bool {
        self.tables.contains_key(&(si, i)) || self.edited.contains_key(&(si, i))
    }

    /// What an edited PivotTable that stays on its cache is written from: the cache, its id and
    /// the part it had.
    pub(super) fn take_edited(&mut self, si: usize, i: usize) -> Option<(Cache, u32, PreservedPart)> {
        self.edited.remove(&(si, i))
    }

    /// The items chosen now in the slicer cache `name`, by their place in the pivot cache, when
    /// they aren't those it was read with.
    pub fn chosen(&self, name: &str) -> Option<&[bool]> {
        self.chosen.get(name).map(Vec::as_slice)
    }

    /// Whether one of them uses the cache part of this normalized name.
    pub fn uses(&self, cache: &str) -> bool {
        self.caches.contains_key(cache)
    }

    /// The cache definition part `part` as it has to be written.
    pub fn cache(&self, part: &PreservedPart) -> PreservedPart {
        let mut out = part.clone();
        let Some(change) = self.caches.get(&normalize(&part.name)).filter(|c| **c != CacheChange::default()) else { return out };
        // The root only: its extensions have an element of the same name.
        let mut root = true;
        let data = edit(&part.data, &mut |name, attrs| {
            let root = std::mem::take(&mut root);
            match (name, &change.source) {
                (_, _) if root && change.refresh => set(attrs, "refreshOnLoad", "1"),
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
    pt.same_report(&k.table)
}

/// The labels of the field `name` that `pt` lets through; `None` when it has no filter.
fn selected<'a>(pt: &'a PivotTable, name: &str) -> Option<&'a [String]> {
    pt.filters.iter().find(|f| same(&f.source_col, name)).and_then(|f| f.selected.as_deref())
}

fn same_items(a: Option<&[String]>, b: Option<&[String]>) -> bool {
    let set = |s: &[String]| s.iter().map(|l| l.to_lowercase()).collect::<std::collections::BTreeSet<_>>();
    a.map(set) == b.map(set)
}

type Edited = ((Cache, u32, PreservedPart), Vec<(String, Vec<bool>)>);

/// The edited PivotTable `pt`, for it to stay on its cache, and the slicers that now choose other
/// items. `None` when no slicer needs it, or when it can't stay or its slicers can't follow it.
fn edited_on_cache(wb: &Workbook, si: usize, pt: &PivotTable, k: &PreservedPivot, cell_text: CellText) -> Option<Edited> {
    let kept = wb.preserved.as_deref()?;
    let id = wb.sheet(si)?.file_id;
    let filters_it =
        |c: &&PreservedSlicerCache| matches!(&c.filters, SlicerTarget::Pivots(on) if on.iter().any(|(tab, name)| *tab == id && *name == pt.name));
    let slicers: Vec<&PreservedSlicerCache> = kept.slicer_caches.iter().filter(filters_it).collect();
    // A refresh on open would lose GridCraft's distinct counts.
    if slicers.is_empty() || pt.source != k.table.source || pt.values.iter().any(|v| v.func == PivotFunc::DistinctCount) {
        return None;
    }
    let table = xml::parse(&k.part.data).ok()?;
    // The model has neither the dates a timeline chooses nor filters by label or value.
    if table.child("filters").is_some() {
        return None;
    }
    let mut changed = vec![];
    for c in slicers {
        let field = xml::parse(&c.part.data).ok()?.attr("sourceName")?.to_string();
        let now = selected(pt, &field);
        if same_items(now, selected(&k.table, &field)) {
            continue;
        }
        let SlicerTarget::Pivots(on) = &c.filters else { return None };
        // All it filters have the same items.
        let agree = on.iter().all(|(tab, name)| {
            let sheet = wb.sheets.iter().find(|s| s.file_id == *tab);
            sheet.is_none_or(|s| s.pivots.iter().find(|p| p.name == *name).is_some_and(|p| same_items(now, selected(p, &field))))
        });
        if !agree {
            return None;
        }
        changed.push((c.name.clone(), field));
    }
    let file = kept.parts.iter().find(|p| normalize(&p.name) == normalize(&k.cache))?;
    let file = xml::parse(&file.data).ok()?;
    let cache = build_cache(wb, pt, si, cell_text)?.laid_out_as(&file, &table, pt, wb.date_system)?;
    let chosen = changed.into_iter().map(|(name, field)| Some((name, cache.chosen(&field, selected(pt, &field))?))).collect::<Option<_>>()?;
    Some(((cache, table.attr_u32("cacheId")?, k.part.clone()), chosen))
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
