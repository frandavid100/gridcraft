//! Slicers and timelines, which GridCraft shows but doesn't use, kept as they were.
//!
//! A slicer is spread over the package: its cache (`xl/slicerCaches`), which says what it filters
//! and which items are chosen, belongs to the workbook; the slicer itself (`xl/slicers`), with its
//! caption and style, to the sheet it is on; and its frame, which names it, to that sheet's
//! drawing. A timeline is the same with other names. All of it is kept, and written back while
//! what the cache filters is there: a PivotTable written from its original parts (the cache names
//! the pivot cache by id and its items by position) or a column of a table. A slicer whose target
//! is gone is left out whole.

use std::collections::BTreeMap;

use super::*;

/// The extension elements that list slicers and timelines, which [`super`] writes.
const EXTENSIONS: &[&str] = &[PIVOT_CACHES.uri, TABLE_CACHES.uri, TIMELINE_CACHES.uri, PIVOT_SLICERS.uri, TABLE_SLICERS.uri, TIMELINES.uri];

/// Whether an extension lists slicers or timelines.
pub(crate) fn is_slicer_extension(uri: &str) -> bool {
    EXTENSIONS.iter().any(|u| u.eq_ignore_ascii_case(uri))
}

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const X15: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";

/// An extension that lists the parts of an owner: its URI, list element and item element.
struct List {
    uri: &'static str,
    list: &'static str,
    item: &'static str,
}

const PIVOT_CACHES: List = List { uri: "{BBE1A952-AA13-448e-AADC-164F8A28A991}", list: "x14:slicerCaches", item: "x14:slicerCache" };
const TABLE_CACHES: List = List { uri: "{46BE6895-7355-4a93-B00E-2C351335B9C9}", list: "x15:slicerCaches", item: "x14:slicerCache" };
const TIMELINE_CACHES: List = List { uri: "{D0CA8CA8-9F24-4464-BF8E-62219DCF47F9}", list: "x15:timelineCacheRefs", item: "x15:timelineCacheRef" };
const PIVOT_SLICERS: List = List { uri: "{A8765BA9-456A-4dab-B4F3-ACF838C121DE}", list: "x14:slicerList", item: "x14:slicer" };
const TABLE_SLICERS: List = List { uri: "{3A4CF648-6AED-40f4-86FF-DC5316D8AED3}", list: "x14:slicerList", item: "x14:slicer" };
const TIMELINES: List = List { uri: "{7E03D99C-DC04-49d9-9315-930204A7B6E9}", list: "x15:timelineRefs", item: "x15:timelineRef" };

const CACHE_KINDS: &[&str] = &["slicerCache", "timelineCache"];
const KINDS: &[&str] = &["slicer", "timeline"];

/// What a cache or a slicer part is of, which decides where it is listed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Of {
    Pivots,
    Table,
    Timeline,
}

impl Of {
    fn cache(c: &PreservedSlicerCache) -> Of {
        match c.filters {
            SlicerTarget::Table { .. } => Of::Table,
            SlicerTarget::Pivots(_) if c.part.content_type.to_ascii_lowercase().contains("timeline") => Of::Timeline,
            SlicerTarget::Pivots(_) => Of::Pivots,
        }
    }

    /// The relationship type of a cache, and of the part that lists the slicers.
    fn rel_types(self) -> (&'static str, &'static str) {
        match self {
            Of::Timeline => (
                "http://schemas.microsoft.com/office/2011/relationships/timelineCache",
                "http://schemas.microsoft.com/office/2011/relationships/timeline",
            ),
            _ => (
                "http://schemas.microsoft.com/office/2007/relationships/slicerCache",
                "http://schemas.microsoft.com/office/2007/relationships/slicer",
            ),
        }
    }
}

fn extension(list: &List, ids: &[String]) -> String {
    let mut s = format!("<ext uri=\"{}\" xmlns:x14=\"{X14}\" xmlns:x15=\"{X15}\" xmlns:r=\"{NS_REL}\"><{}>", list.uri, list.list);
    for id in ids {
        let _ = write!(s, "<{} r:id=\"{}\"/>", list.item, esc_attr(id));
    }
    let _ = write!(s, "</{}></ext>", list.list);
    s
}

/// The slicers or timelines a slicer part lists: (name, name of its cache).
fn listed(part: &PreservedPart) -> Vec<(String, String)> {
    let Ok(x) = xml::parse(&part.data) else { return vec![] };
    let one = |e: &xml::El| Some((e.attr("name")?.to_string(), e.attr("cache")?.to_string()));
    x.children.iter().filter(|e| KINDS.contains(&e.name.as_str())).filter_map(one).collect()
}

/// The names of the slicers and timelines whose frames are in a kept piece of a drawing.
pub(crate) fn frames(x: &str) -> Vec<String> {
    fn find(e: &xml::El, out: &mut Vec<String>) {
        if matches!(e.name.as_str(), "slicer" | "timeslicer") {
            out.extend(e.attr("name").map(str::to_string));
        }
        e.children.iter().for_each(|c| find(c, out));
    }
    let mut out = vec![];
    if let Ok(x) = xml::parse(x.as_bytes()) {
        find(&x, &mut out);
    }
    out
}

/// Whether a kept piece of a drawing shows a slicer or a timeline.
pub fn shows_slicer(x: &str) -> bool {
    !frames(x).is_empty()
}

/// The names of the slicers and timelines kept with a sheet.
pub(super) fn kept_names(sheet: &Sheet) -> HashSet<String> {
    sheet.preserved.as_deref().into_iter().flat_map(|p| &p.slicers).flat_map(listed).map(|(name, _)| name).collect()
}

// ---------------------------------------------------------------- reading

/// The tables of the file being read: by their id there, the model's and the columns' ids and names.
pub type TableIds = HashMap<u32, (u32, Vec<(u32, String)>)>;

impl KeptReader {
    /// Keeps the slicers and timelines: the caches of the workbook part `wb_part`, and those of
    /// each sheet part in `sheets` that show one. Their frames are kept by [`Self::groups`].
    pub fn slicers(&mut self, cx: &mut Ctx<'_>, wb: &mut Workbook, wb_part: &str, sheets: &[(usize, String)], tables: &TableIds) {
        let rels: Vec<PreservedRel> = self.rels_of(cx, wb_part).into_iter().filter(|r| !r.external && is_kind(r, CACHE_KINDS)).collect();
        if rels.is_empty() {
            return;
        }
        if !self.keeps() {
            cx.warn("slicers and timelines are not kept on save in this file");
            return;
        }
        let mut caches = vec![];
        for r in &rels {
            match self.leaf(cx, r, CACHE_KINDS).and_then(|part| read_cache(part, tables)) {
                Ok(c) => caches.push(c),
                Err(why) => cx.warn(format!("the slicer cache {} was dropped with its slicers: {why}", r.target)),
            }
        }
        let known: HashSet<&str> = caches.iter().map(|c| c.name.as_str()).collect();
        let mut n = 0;
        for (i, part) in sheets {
            let mut found = vec![];
            for r in self.rels_of(cx, part).iter().filter(|r| !r.external && is_kind(r, KINDS)) {
                match self.leaf(cx, r, KINDS) {
                    Ok(part) => found.push(part),
                    Err(why) => cx.warn(format!("the slicers of {} were dropped: {why}", r.target)),
                }
            }
            found.retain(|p| listed(p).iter().any(|(_, cache)| known.contains(cache.as_str())));
            if found.is_empty() {
                continue;
            }
            n += found.iter().map(|p| listed(p).len()).sum::<usize>();
            if let Some(sheet) = wb.sheet_mut(*i) {
                let mut p = sheet.preserved.as_deref().cloned().unwrap_or_default();
                p.slicers = found;
                sheet.preserved = Some(Arc::new(p));
            }
        }
        if n > 0 {
            cx.warn(format!("{n} slicer(s) or timeline(s) can be seen but not used; they are kept for saving as XLSX"));
        }
        if !caches.is_empty() {
            let mut p = wb.preserved.as_deref().cloned().unwrap_or_default();
            p.slicer_caches = caches;
            wb.preserved = Some(Arc::new(p));
        }
    }

    /// The part `r` leads to, which has to be alone.
    fn leaf(&mut self, cx: &mut Ctx<'_>, r: &PreservedRel, kinds: &[&str]) -> Result<PreservedPart, String> {
        let mut parts = self.closure(cx, r, &HashSet::new(), kinds)?;
        match (parts.pop(), parts.is_empty()) {
            (Some(part), true) => Ok(part),
            _ => Err("it refers to other parts".into()),
        }
    }
}

fn read_cache(part: PreservedPart, tables: &TableIds) -> Result<PreservedSlicerCache, String> {
    let x = xml::parse(&part.data).map_err(|e| e.to_string())?;
    let name = x.attr("name").ok_or("it has no name")?.to_string();
    let of_table = x.child("extLst").into_iter().flat_map(|l| l.kids("ext")).find_map(|e| e.child("tableSlicerCache"));
    let filters = match of_table {
        Some(t) => {
            let found = t.attr_u32("tableId").and_then(|id| tables.get(&id)).and_then(|(table, columns)| {
                let id = t.attr_u32("column")?;
                let index = columns.iter().position(|(c, _)| *c == id)?;
                Some(SlicerTarget::Table { table: *table, column: columns.get(index)?.1.clone(), index, columns: columns.len() })
            });
            found.ok_or("its table is not in the workbook")?
        }
        None => {
            let pivots = x.child("pivotTables").into_iter().flat_map(|p| p.kids("pivotTable"));
            let pivots: Vec<_> = pivots.filter_map(|p| Some((p.attr_u32("tabId")?, p.attr("name")?.to_string()))).collect();
            if pivots.is_empty() {
                return Err("it filters nothing".into());
            }
            SlicerTarget::Pivots(pivots)
        }
    };
    Ok(PreservedSlicerCache { name, part, filters })
}

// ---------------------------------------------------------------- writing

/// The slicers and timelines a save writes.
#[derive(Default)]
pub struct KeptSlicers {
    /// What the caches that are written are of, by their name.
    live: HashMap<String, Of>,
    /// Caches of table columns, whose table ids are known once the sheets are written: (written
    /// part, its bytes, the table's id in the model, the column's id).
    of_tables: Vec<(String, Arc<[u8]>, u32, usize)>,
    /// The written id of each table, by its id in the model.
    pub table_ids: HashMap<u32, u32>,
}

/// The PivotTables that a save writes on the caches they had, by the `sheetId` of their sheet
/// and their name.
fn live_pivots(wb: &Workbook, pivots: &crate::pivot::KeptPivots) -> HashSet<(u32, String)> {
    let caches = wb.preserved.as_deref();
    let mut out = HashSet::new();
    let mut ids = HashSet::new();
    for (si, sheet) in wb.sheets.iter().enumerate() {
        // Another sheet with the same id gets a new one (`SheetIds`).
        if sheet.file_id == 0 || !ids.insert(sheet.file_id) {
            continue;
        }
        let modelled = sheet.pivots.iter().enumerate().filter(|(i, _)| pivots.on_its_cache(si, *i)).map(|(_, pt)| pt.name.clone());
        let unmodelled = sheet.preserved.as_deref().into_iter().flat_map(|p| &p.parts).filter(|q| q.content_type == CT_PIVOT_TABLE).filter(|q| {
            let mut to = q.rels.iter().filter(|r| !r.external && is_kind(r, &["pivotCacheDefinition"]));
            to.all(|r| caches.is_some_and(|c| c.parts.iter().any(|k| normalize(&k.name) == normalize(&r.target))))
        });
        let unmodelled = unmodelled.filter_map(|q| xml::parse(&q.data).ok()?.attr("name").map(str::to_string));
        out.extend(modelled.chain(unmodelled).map(|name| (sheet.file_id, name)));
    }
    out
}

/// The table of a slicer's target, and the place of its column there now.
pub fn slicer_column(wb: &Workbook, filters: &SlicerTarget) -> Option<(u32, usize)> {
    let SlicerTarget::Table { table, column, index, columns } = filters else { return None };
    let t = wb.sheets.iter().flat_map(|s| &s.tables).find(|t| t.id == *table)?;
    let at = t.columns.iter().position(|c| c.name == *column).or_else(|| (t.columns.len() == *columns).then_some(*index))?;
    Some((*table, at))
}

/// The names of the slicers and timelines read from the file that a save as XLSX would leave out,
/// because the PivotTables they filter were edited or what they filter was deleted.
pub fn slicers_left_out(wb: &Workbook) -> Vec<String> {
    let Some(p) = wb.preserved.as_deref().filter(|p| !p.slicer_caches.is_empty()) else { return vec![] };
    let pivots = live_pivots(wb, &crate::pivot::KeptPivots::new(wb, crate::FunctionInfo::default().cell_text));
    let gone = |c: &&PreservedSlicerCache| match &c.filters {
        SlicerTarget::Pivots(on) => !on.iter().any(|p| pivots.contains(p)),
        table => slicer_column(wb, table).is_none(),
    };
    let gone: HashSet<&str> = p.slicer_caches.iter().filter(gone).map(|c| c.name.as_str()).collect();
    let shown = wb.sheets.iter().filter_map(|s| s.preserved.as_deref()).flat_map(|p| &p.slicers).flat_map(listed);
    shown.filter(|(_, cache)| gone.contains(cache.as_str())).map(|(name, _)| name).collect()
}

/// Writes the caches whose target is written; returns the workbook's extensions that list them.
pub(super) fn write_caches(wb: &Workbook, wb_rels: &mut Rels, out: &mut Out) -> String {
    let Some(p) = wb.preserved.as_deref().filter(|p| !p.slicer_caches.is_empty()) else { return String::new() };
    let pivots = live_pivots(wb, &out.kept.pivots);
    let mut ids: BTreeMap<Of, Vec<String>> = BTreeMap::new();
    for c in &p.slicer_caches {
        let mut part = c.part.clone();
        let table = slicer_column(wb, &c.filters);
        match &c.filters {
            SlicerTarget::Pivots(on) if on.iter().any(|p| pivots.contains(p)) => {
                if !on.iter().all(|p| pivots.contains(p)) {
                    let Some(data) = without_pivots(&part.data, &pivots) else { continue };
                    part.data = data.into();
                }
                if let Some(chosen) = out.kept.pivots.chosen(&c.name) {
                    let Some(data) = with_chosen(&part.data, chosen) else { continue };
                    part.data = data.into();
                }
            }
            SlicerTarget::Table { .. } if table.is_some() => {}
            _ => continue,
        }
        let of = Of::cache(c);
        let name = write_leaf(&part, out);
        if let Some((table, column)) = table {
            out.kept.slicers.of_tables.push((name.clone(), part.data.clone(), table, column));
        }
        ids.entry(of).or_default().push(wb_rels.add_uri(of.rel_types().0, &format!("/{name}")));
        out.kept.slicers.live.insert(c.name.clone(), of);
    }
    let list = |of: &Of| match of {
        Of::Pivots => &PIVOT_CACHES,
        Of::Table => &TABLE_CACHES,
        Of::Timeline => &TIMELINE_CACHES,
    };
    ids.iter().map(|(of, ids)| extension(list(of), ids)).collect()
}

fn write_leaf(part: &PreservedPart, out: &mut Out) -> String {
    let name = out.kept.claim(&part.name);
    out.part(&name, Some(&part.content_type), part.data.to_vec());
    name
}

/// A cache without the PivotTables that aren't written.
fn without_pivots(data: &[u8], live: &HashSet<(u32, String)>) -> Option<Vec<u8>> {
    let x = xml::parse(data).ok()?;
    let mut keep = x.child("pivotTables")?.kids("pivotTable").map(|p| {
        let id = (p.attr_u32("tabId"), p.attr("name").map(str::to_string));
        matches!(id, (Some(tab), Some(name)) if live.contains(&(tab, name.clone())))
    });
    edit(data, &mut |name, _| name != "pivotTable" || keep.next().unwrap_or(false))
}

/// A cache with other items chosen, by their place in the pivot cache.
fn with_chosen(data: &[u8], chosen: &[bool]) -> Option<Vec<u8>> {
    edit(data, &mut |name, attrs| {
        if name == "i" {
            let x = attrs.iter().find(|(k, _)| k == "x").and_then(|(_, v)| v.trim().parse::<usize>().ok()).unwrap_or(0);
            attrs.retain(|(k, _)| k != "s");
            if chosen.get(x).copied().unwrap_or(false) {
                set(attrs, "s", "1");
            }
        }
        true
    })
}

/// Writes the slicers and timelines of a sheet whose caches are written; returns the sheet's
/// extensions that list them.
pub fn write_slicers(sheet: &Sheet, rels: &mut Rels, out: &mut Out) -> String {
    let mut ids: BTreeMap<Of, Vec<String>> = BTreeMap::new();
    for part in sheet.preserved.as_deref().into_iter().flat_map(|p| &p.slicers) {
        let caches: Vec<Option<Of>> = listed(part).iter().map(|(_, cache)| out.kept.slicers.live.get(cache).copied()).collect();
        let Some(of) = caches.iter().flatten().next().copied() else { continue };
        let mut part = part.clone();
        if caches.contains(&None) {
            let live = &out.kept.slicers.live;
            let data = edit(&part.data, &mut |name, attrs| {
                let cache = attrs.iter().find(|(k, _)| k == "cache").and_then(|(_, v)| quick_xml::escape::unescape(v).ok());
                !KINDS.contains(&name) || cache.is_some_and(|c| live.contains_key(c.as_ref()))
            });
            let Some(data) = data else { continue };
            part.data = data.into();
        }
        let name = write_leaf(&part, out);
        ids.entry(of).or_default().push(rels.add_uri(of.rel_types().1, &format!("/{name}")));
    }
    let list = |of: &Of| match of {
        Of::Pivots => &PIVOT_SLICERS,
        Of::Table => &TABLE_SLICERS,
        Of::Timeline => &TIMELINES,
    };
    ids.iter().map(|(of, ids)| extension(list(of), ids)).collect()
}

/// Whether every slicer and timeline in a kept piece of a sheet's drawing is written.
pub(super) fn frames_written(sheet: &Sheet, x: &str, out: &KeptOut) -> bool {
    let names = frames(x);
    if names.is_empty() {
        return true;
    }
    let slicers: HashMap<String, String> = sheet.preserved.as_deref().into_iter().flat_map(|p| &p.slicers).flat_map(listed).collect();
    names.iter().all(|n| slicers.get(n).is_some_and(|cache| out.slicers.live.contains_key(cache)))
}

/// Gives the caches of table columns the ids their tables have in the written file.
pub fn finish_slicers(out: &mut Out) {
    for (part, data, table, column) in std::mem::take(&mut out.kept.slicers.of_tables) {
        let Some(id) = out.kept.slicers.table_ids.get(&table).copied() else { continue };
        let data = edit(&data, &mut |name, attrs| {
            if name == "tableSlicerCache" {
                set(attrs, "tableId", &id.to_string());
                set(attrs, "column", &(column + 1).to_string());
            }
            true
        });
        if let Some(data) = data {
            out.replace(&part, data);
        }
    }
}
