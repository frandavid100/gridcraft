use super::write::{group_names, shared_item};
use super::{
    CUSTOM_SUBTOTALS, CellRef, Ctx, DateSystem, EXT_GC_DATA_FIELD, EXT_X14_FIELD, EXT_X14_TABLE, EXT_XPDL_TABLE, El, HashMap, IoError, MAX_FIELDS,
    PivotCalcField, PivotDateGroup, PivotField, PivotFilter, PivotFunc, PivotGroupBy, PivotGroups, PivotLayout, PivotScopeItem, PivotShape,
    PivotShowAs, PivotSort, PivotTable, PivotValue, RangeRef, VALUES_FIELD, Value, abs_range, func_caption, func_from, number_to_text, quote_sheet,
    same, serial_from_iso_ymd,
};

/// A cache field as read.
#[derive(Clone, Debug, Default)]
struct FieldIn {
    /// Names of its date groups in the language of the file: (our name, the file's).
    local: Vec<(String, String)>,
    /// It has blank cells.
    blank: bool,
    name: String,
    database: bool,
    /// Shared item captions.
    items: Vec<String>,
    /// (base field, grouping, group item captions); grouping `None` = unsupported grouping.
    group: Option<(Option<usize>, Option<PivotDateGroup>, Vec<String>)>,
    /// A calculated field's formula.
    formula: Option<String>,
    /// Its name among the groups of the cache: the areas use those and not the field itself.
    grouped: Option<String>,
}

impl FieldIn {
    /// What the report calls it when its name here is only ours: a column grouped in place.
    fn shown(&self) -> Option<&str> {
        (self.database && self.grouped.is_some()).then_some(self.name.as_str())
    }
}

impl FieldIn {
    fn labels(&self) -> &[String] {
        match &self.group {
            Some((_, _, items)) if !items.is_empty() => items,
            _ => &self.items,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct CacheIn {
    source: String,
    /// The fields that group the items of another.
    groups: Vec<PivotGroups>,
    fields: Vec<FieldIn>,
    /// Set when the PivotTables on this cache are kept as they are, not modelled.
    kept: Option<KeptSource>,
}

/// Where the data of a PivotTable GridCraft keeps unchanged (doesn't model) comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptSource {
    /// A range or name in another workbook.
    OtherWorkbook,
    /// A data connection of the workbook (`xl/connections.xml`) other than its Data Model.
    Connection,
    /// The workbook's Data Model (Power Pivot), through its model connection.
    DataModel,
    /// This workbook: a PivotTable that is modelled, or one of a kind that isn't.
    Workbook,
}

impl KeptSource {
    pub(crate) fn describe(self) -> &'static str {
        match self {
            KeptSource::OtherWorkbook => "another workbook",
            KeptSource::Connection => "a data connection",
            KeptSource::DataModel => "the workbook's Data Model",
            KeptSource::Workbook => "a source GridCraft doesn't support",
        }
    }
}

/// A PivotTable GridCraft doesn't model (its data is in another workbook, a data connection or
/// the Data Model), kept unchanged for saving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalPivot {
    /// The id of the sheet's relationship to the PivotTable part.
    pub rel_id: String,
    /// The pivot cache definition part it uses.
    pub cache_part: String,
    pub source: KeptSource,
}

/// The PivotTables of a sheet: those modelled, and those kept as they are.
#[derive(Debug, Default)]
pub struct SheetPivots {
    pub tables: Vec<PivotTable>,
    pub external: Vec<ExternalPivot>,
    /// Where each of `tables` was read from, by its id: its original parts are kept too.
    pub origins: Vec<(u32, ExternalPivot)>,
}

/// Workbook-level pivot cache lookup, filled from `<pivotCaches>`; caches are parsed once.
#[derive(Default)]
pub struct CachesIn {
    by_id: HashMap<u32, String>,
    parsed: HashMap<String, Option<CacheIn>>,
    next_id: u32,
    /// The workbook's data connections (`connectionId` → whether it is the Data Model's).
    connections: HashMap<u32, bool>,
}

impl CachesIn {
    pub fn new(wb_xml: &El, wb_rels: &[crate::package::Rel]) -> CachesIn {
        let mut by_id = HashMap::new();
        if let Some(pc) = wb_xml.child("pivotCaches") {
            for c in pc.kids("pivotCache") {
                if let (Some(id), Some(rid)) = (c.attr_u32("cacheId"), c.attr("id"))
                    && let Some(r) = wb_rels.iter().find(|r| r.id == rid)
                {
                    by_id.insert(id, r.target.clone());
                }
            }
        }
        CachesIn { by_id, parsed: HashMap::new(), next_id: 1, connections: HashMap::new() }
    }

    /// The parts of the caches, by their id.
    pub fn parts(&self) -> impl Iterator<Item = (u32, &str)> {
        self.by_id.iter().map(|(id, part)| (*id, part.as_str()))
    }

    /// Reads the ids of the workbook's data connections (`xl/connections.xml`), which caches on a
    /// connection or the Data Model name by `connectionId`.
    pub fn read_connections(&mut self, cx: &mut Ctx<'_>, wb_rels: &[crate::package::Rel]) {
        let Some(r) = wb_rels.iter().find(|r| r.kind == "connections" && !r.external) else { return };
        let Ok(Some(x)) = cx.optional_xml(&r.target) else { return };
        for c in x.kids("connection").take(MAX_CONNECTIONS) {
            let Some(id) = c.attr_u32("id") else { continue };
            // The model connection: `<x15:connection model="1">` in its extension list (Excel
            // also gives it `<dbPr command="Model">`).
            let x15_model = c.child("extLst").is_some_and(|l| l.kids("ext").filter_map(|e| e.child("connection")).any(|x| x.flag("model", false)));
            let dbpr_model = c.attr("type") == Some("5") && c.child("dbPr").and_then(|d| d.attr("command")) == Some("Model");
            self.connections.insert(id, x15_model || dbpr_model);
        }
    }
}

/// Most data connections read from `xl/connections.xml`.
const MAX_CONNECTIONS: usize = 100_000;

fn item_label_el(e: &El, sys: DateSystem) -> String {
    let v = e.attr("v").unwrap_or("");
    match e.name.as_str() {
        "m" => "(blank)".into(),
        "n" => v.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map(number_to_text).unwrap_or_else(|| v.to_string()),
        "b" => if matches!(v.trim(), "1" | "true") { "TRUE" } else { "FALSE" }.into(),
        // Cache dates count real days from the epoch, as Excel writes them (see `iso`).
        "d" => crate::sheet_read::parse_iso_datetime_with(v, |y, m, d| serial_from_iso_ymd(sys, y, m, d))
            .map(number_to_text)
            .unwrap_or_else(|| v.to_string()),
        _ => v.to_string(),
    }
}

/// The relationship kinds of a cache's link to another workbook.
const EXTERNAL_LINKS: [&str; 6] = ["externalLinkPath", "xlPathMissing", "xlStartup", "xlAlternateStartup", "xlLibrary", "externalLink"];

/// The cache of PivotTables that are kept as they are.
fn unmodelled(source: KeptSource) -> Option<CacheIn> {
    Some(CacheIn { source: String::new(), groups: vec![], fields: vec![], kept: Some(source) })
}

fn read_cache(cx: &mut Ctx<'_>, part: &str, sheet_name: &str, connections: &HashMap<u32, bool>) -> Option<CacheIn> {
    // A cache that can't be read loses its PivotTable: say so instead of dropping it silently.
    // An oversized cache is refused before it inflates, so warning and opening the rest is safe.
    let x = match cx.optional_xml(part) {
        Ok(Some(x)) => x,
        Ok(None) => {
            cx.warn(format!("a PivotTable's cache {part} is missing or could not be read; kept as plain cells"));
            return None;
        }
        Err(IoError::TooLarge(m)) => {
            cx.warn(format!("a PivotTable's cache is too large to read ({m}); kept as plain cells"));
            return None;
        }
        Err(e) => {
            cx.warn(format!("a PivotTable's cache could not be read ({e}); kept as plain cells"));
            return None;
        }
    };
    if x.name != "pivotCacheDefinition" {
        cx.warn(format!("{part} is not a pivot cache definition; its PivotTable was kept as plain cells"));
        return None;
    }
    let src = x.child("cacheSource");
    let ty = src.and_then(|s| s.attr("type")).unwrap_or("worksheet");
    // A data connection or the Data Model (OLAP): kept as it is when the workbook has that
    // connection.
    if ty == "external" {
        let model = src.and_then(|s| s.attr_u32("connectionId")).and_then(|id| connections.get(&id).copied());
        let Some(model) = model else {
            cx.warn("a PivotTable's data connection is not in the workbook; kept as plain cells");
            return None;
        };
        return unmodelled(if model { KeptSource::DataModel } else { KeptSource::Connection });
    }
    if ty != "worksheet" {
        return unmodelled(KeptSource::Workbook);
    }
    let ws = src.and_then(|s| s.child("worksheetSource"));
    // A source in another workbook: `r:id` names the cache's link to that workbook's path.
    if let Some(rid) = ws.and_then(|w| w.attr("id")) {
        // Excel gives the link another type when it doesn't find the workbook (`xlPathMissing`).
        let linked =
            cx.pkg.rels(part).ok().is_some_and(|rels| rels.iter().any(|r| r.id == rid && r.external && EXTERNAL_LINKS.contains(&r.kind.as_str())));
        if !linked {
            cx.warn("a PivotTable's source is in another workbook that its cache doesn't name; kept as plain cells");
            return None;
        }
        return unmodelled(KeptSource::OtherWorkbook);
    }
    let source = match ws {
        Some(w) if w.attr("name").is_some_and(|n| !n.trim().is_empty()) => w.attr("name").unwrap_or("").trim().to_string(),
        Some(w) => {
            let r = w.attr("ref").map(|r| r.replace('$', "")).and_then(|r| RangeRef::parse(&r));
            let Some(r) = r else { return unmodelled(KeptSource::Workbook) };
            let sheet = w.attr("sheet").filter(|s| !s.is_empty()).unwrap_or(sheet_name);
            format!("{}!{}", quote_sheet(sheet), abs_range(&r))
        }
        None => return unmodelled(KeptSource::Workbook),
    };
    let sys = cx.date_system;
    let mut fields = Vec::new();
    let mut truncated = false;
    if let Some(cf) = x.child("cacheFields") {
        for f in capped(cf.kids("cacheField"), &mut truncated) {
            let items = f.child("sharedItems").map(|si| si.children.iter().map(|e| item_label_el(e, sys)).collect()).unwrap_or_default();
            let mut local = vec![];
            let group = f.child("fieldGroup").map(|g| {
                let base = g.attr_u32("base").map(|b| b as usize);
                let by = match g.child("rangePr").map(|r| r.attr("groupBy").unwrap_or("range")) {
                    Some("years") => Some(PivotDateGroup::Years),
                    Some("quarters") => Some(PivotDateGroup::Quarters),
                    Some("months") => Some(PivotDateGroup::Months),
                    Some("days") => Some(PivotDateGroup::Days),
                    _ => None,
                };
                let gi = g.child("groupItems").map(|gi| gi.children.iter().map(|e| item_label_el(e, sys)).collect()).unwrap_or_default();
                let (gi, own) = date_names(by, gi);
                local = own;
                (base, by, gi)
            });
            // One that others group, without groups of its own.
            let group = group.filter(|(base, by, items): &(_, _, Vec<String>)| base.is_some() || by.is_some() || !items.is_empty());
            fields.push(FieldIn {
                grouped: None,
                local,
                blank: f.child("sharedItems").is_some_and(|si| si.flag("containsBlank", false)),
                name: f.attr("name").unwrap_or("").to_string(),
                database: f.flag("databaseField", true),
                items,
                group,
                formula: f.attr("formula").map(str::to_string),
            });
        }
    }
    if truncated {
        cx.warn(format!("{part}: cache fields past {MAX_FIELDS} were dropped; its PivotTables may be incomplete"));
    }
    if fields.is_empty() {
        return unmodelled(KeptSource::Workbook);
    }
    let groups = x.child("cacheFields").map(|cf| groups_of(cf, &mut fields, sys)).unwrap_or_default();
    Some(CacheIn { source, groups, fields, kept: None })
}

/// The fields of a cache that group the items of another, chosen by hand or stretches of numbers.
/// The others, which aren't known here, stay without a name in `fields` ([`FieldIn::grouped`]).
fn groups_of(list: &El, fields: &mut [FieldIn], sys: DateSystem) -> Vec<PivotGroups> {
    let mut out: Vec<PivotGroups> = vec![];
    let all: Vec<&El> = list.kids("cacheField").take(fields.len()).collect();
    for (i, f) in all.iter().enumerate() {
        let Some(g) = f.child("fieldGroup") else { continue };
        let (Some(items), Some(base)) = (g.child("groupItems"), g.attr_u32("base").map(|b| b as usize)) else { continue };
        let own = !f.flag("databaseField", true);
        let Some(by) = (if own { chosen_groups(g, items, all.get(base).copied().filter(|_| base < i), sys) } else { None })
            .or_else(|| if base == i { number_groups(g, items, sys) } else { None })
        else {
            continue;
        };
        let Some(base) = fields.get(base).map(|b| b.grouped.clone().unwrap_or_else(|| b.name.clone())) else { continue };
        let mut name = f.attr("name").unwrap_or("").to_string();
        if !own {
            name.push_str(" (grouped)");
            while fields.iter().any(|f| same(&f.name, &name)) {
                name.push('*');
            }
        }
        if let Some(f) = fields.get_mut(i) {
            f.grouped = Some(name.clone());
        }
        out.push(PivotGroups { name, base: if own { base } else { f.attr("name").unwrap_or("").to_string() }, by });
    }
    out
}

/// The groups of items chosen by hand of the field `of`.
fn chosen_groups(g: &El, items: &El, of: Option<&El>, sys: DateSystem) -> Option<PivotGroupBy> {
    let places = g.child("discretePr")?;
    let of = of?;
    let shared = match of.child("fieldGroup").and_then(|g| g.child("groupItems").map(|i| (g, i))) {
        // Groups of groups; those of dates or numbers have other items than the source.
        Some((g, items)) => g.child("discretePr").map(|_| items)?,
        None => of.child("sharedItems")?,
    };
    let named: Vec<(Value, Value)> = shared
        .children
        .iter()
        .zip(places.kids("x"))
        .map(|(item, x)| Some((shared_item(item, sys), shared_item(items.children.get(x.attr_u32("v")? as usize)?, sys))))
        .collect::<Option<_>>()?;
    (named.len() == shared.children.len()).then_some(PivotGroupBy::Items(named))
}

/// The stretches of numbers of a field. `None` too when it names them as we wouldn't: then it is
/// a grouping that isn't known here.
fn number_groups(g: &El, items: &El, sys: DateSystem) -> Option<PivotGroupBy> {
    let r = g.child("rangePr").filter(|r| r.attr("groupBy").unwrap_or("range") == "range")?;
    let number = |a: &str| r.attr(a).and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
    let (start, end, by) = (number("startNum")?, number("endNum")?, number("groupInterval").unwrap_or(1.0));
    let names: Vec<String> = items.children.iter().map(|e| item_label_el(e, sys)).collect();
    let blank = names.first()?.strip_prefix(&format!("<{}", number_to_text(start)))?;
    let whole = [true, false].into_iter().find(|w| PivotGroupBy::stretches(start, end, by, *w, blank).is_some_and(|(n, _)| n == names))?;
    Some(PivotGroupBy::Numbers {
        start: (!r.flag("autoStart", true)).then_some(start),
        end: (!r.flag("autoEnd", true)).then_some(end),
        by,
        whole,
        blank: blank.to_string(),
    })
}

/// Reads the PivotTables related to a worksheet part. Those whose source is in another workbook,
/// a data connection or the Data Model are listed in [`SheetPivots::external`] (with a warning),
/// not modelled.
pub fn read_pivots(cx: &mut Ctx<'_>, caches: &mut CachesIn, sheet_part: &str, sheet_name: &str) -> Result<SheetPivots, IoError> {
    let rels = cx.pkg.rels(sheet_part)?;
    let mut out = SheetPivots::default();
    for rel in rels.iter().filter(|r| r.kind == "pivotTable" && !r.external) {
        let Some(x) = cx.optional_xml(&rel.target)? else { continue };
        if x.name != "pivotTableDefinition" {
            cx.warn(format!("{} is not a PivotTable definition; skipped", rel.target));
            continue;
        }
        // The cache: the table's own relationship, else the workbook's cache id.
        let trels = cx.pkg.rels(&rel.target)?;
        let cache_part = trels
            .iter()
            .find(|r| r.kind == "pivotCacheDefinition" && !r.external)
            .map(|r| r.target.clone())
            .or_else(|| x.attr_u32("cacheId").and_then(|id| caches.by_id.get(&id).cloned()));
        let Some(cache_part) = cache_part else {
            cx.warn(format!("PivotTable in {} has no cache; kept as plain cells", rel.target));
            continue;
        };
        let cache = match caches.parsed.get(&cache_part) {
            Some(c) => c.clone(),
            None => {
                let c = read_cache(cx, &cache_part, sheet_name, &caches.connections);
                caches.parsed.insert(cache_part.clone(), c.clone());
                c
            }
        };
        let Some(cache) = cache else { continue };
        if let Some(source) = cache.kept {
            let name = x.attr("name").unwrap_or("");
            let from = source.describe();
            cx.warn(format!(
                "PivotTable \"{name}\" on sheet \"{sheet_name}\" gets its data from {from}: it is kept for saving as it is, but can't be edited or refreshed here"
            ));
            out.external.push(ExternalPivot { rel_id: rel.id.clone(), cache_part, source });
            continue;
        }
        if let Some(pt) = read_table(cx, &x, &cache, caches.next_id) {
            caches.next_id = caches.next_id.saturating_add(1);
            out.origins.push((pt.id, ExternalPivot { rel_id: rel.id.clone(), cache_part, source: KeptSource::Workbook }));
            out.tables.push(pt);
        }
    }
    Ok(out)
}

/// What the report of a PivotTable uses that the model has no place for, so computing it here
/// would give another report.
fn not_modelled(x: &El, cache: &CacheIn, layout: PivotLayout) -> Option<&'static str> {
    if x.child("calculatedItems").is_some() {
        return Some("calculated items");
    }
    if x.child("location").and_then(|l| l.attr_u32("colPageCount")).is_some_and(|n| n > 1) {
        return Some("report filters side by side");
    }
    if x.path(&["filters", "filter"]).is_some() {
        return Some("label, value or date filters");
    }
    let modelled = |show: &str| matches!(show, "normal" | "percentOfTotal" | "percentOfCol" | "percentOfRow" | "runTotal" | "rankDescending");
    for d in x.child("dataFields").into_iter().flat_map(|l| l.kids("dataField")) {
        let newer =
            d.child("extLst").into_iter().flat_map(|l| l.kids("ext")).filter_map(|e| e.child("dataField")).find_map(|e| e.attr("pivotShowAs"));
        if !modelled(newer.or(d.attr("showDataAs")).unwrap_or("normal")) {
            return Some("values shown as a difference, an index or a ranking");
        }
    }
    let fields: Vec<&El> = x.child("pivotFields").map(|f| f.kids("pivotField").collect()).unwrap_or_default();
    let on =
        |list: &str| x.child(list).into_iter().flat_map(|l| l.kids("field")).filter_map(|f| f.attr_u32("x")).map(|i| i as usize).collect::<Vec<_>>();
    let rows = on("rowFields");
    for &i in rows.iter().chain(&on("colFields")) {
        let (Some(f), Some(e)) = (cache.fields.get(i), fields.get(i)) else { continue };
        if (f.grouped.is_none() && f.group.as_ref().is_some_and(|(_, by, _)| by.is_none()))
            || (f.group.is_none() && f.formula.is_none() && !f.database)
        {
            return Some("grouped items");
        }
        if has_custom_subtotals(e) {
            return Some("subtotals of its own functions");
        }
    }
    // Only the innermost field's own layout makes no difference.
    let own = |i: &usize| {
        let e = fields.get(*i)?;
        Some(match (e.flag("compact", true), e.flag("outline", true)) {
            (_, false) => PivotLayout::Tabular,
            (true, true) => PivotLayout::Compact,
            (false, true) => PivotLayout::Outline,
        })
    };
    let outer = rows.len().saturating_sub(1);
    if rows.iter().take(outer).any(|i| own(i).is_some_and(|l| l != layout)) {
        return Some("a different layout for some fields");
    }
    if x.child("pivotFields").is_some_and(|f| f.kids("pivotField").any(|e| e.flag("insertBlankRow", false))) {
        return Some("blank rows after each item");
    }
    None
}

/// The items of a date group by our names, and those that the file calls otherwise: it has them in
/// the language it was made in, between one before the first date and one after the last.
fn date_names(by: Option<PivotDateGroup>, mut items: Vec<String>) -> (Vec<String>, Vec<(String, String)>) {
    let Some(by) = by.filter(|by| *by != PivotDateGroup::Years) else { return (items, vec![]) };
    let names = group_names(by);
    if items.len() != names.len() + 2 {
        return (items, vec![]);
    }
    let mut own = vec![];
    for (item, name) in items.iter_mut().skip(1).zip(names) {
        if *item != name {
            own.push((name.clone(), std::mem::replace(item, name)));
        }
    }
    (items, own)
}

/// The items of a pivot field with a custom name: (item label, custom name).
fn renamed_items(e: &El, labels: &[String]) -> Vec<(String, String)> {
    let label = |it: &El| labels.get(it.attr_u32("x")? as usize).cloned();
    items_of(e).iter().filter_map(|it| Some((label(it)?, it.attr("n").filter(|n| !n.is_empty())?.to_string()))).collect()
}

/// A pivot field's data items (not subtotal or grand-total items).
fn items_of(e: &El) -> Vec<&El> {
    e.child("items").map(|it| it.kids("item").filter(|i| i.attr("t").is_none_or(|t| t == "data")).collect()).unwrap_or_default()
}

/// Whether a `<pivotField>` shows subtotals: custom subtotal functions (Field Settings ›
/// Subtotals › Custom, `sumSubtotal` and the like, ECMA-376 §18.10.1.69) turn them on as
/// well as `defaultSubtotal`.
fn field_subtotals(e: &El) -> bool {
    has_custom_subtotals(e) || e.flag("defaultSubtotal", true)
}

fn has_custom_subtotals(e: &El) -> bool {
    CUSTOM_SUBTOTALS.iter().any(|a| e.flag(a, false))
}

/// The x14 element of an `<extLst><ext uri>` (e.g. `x14:pivotField`), if present.
fn x14_ext<'a>(e: &'a El, uri: &str) -> Option<&'a El> {
    let ext = e.child("extLst")?.kids("ext").find(|x| x.attr("uri").is_some_and(|u| u.eq_ignore_ascii_case(uri)))?;
    ext.children.first()
}

/// A pivot field's sort by value, from its `<autoSortScope>`: the data field (dataFields
/// position) the scope's Values reference (`4294967294`) names, and the other references as
/// (cache field, index into that field's `<items>`). `Err(())` for a scope GridCraft can't
/// represent (a reference naming no item or several).
type AutoSort = Result<(usize, Vec<(usize, usize)>), ()>;

fn auto_sort_scope(e: &El) -> Option<AutoSort> {
    let refs = e.path(&["autoSortScope", "pivotArea", "references"])?;
    let r = refs.kids("reference").find(|r| r.attr("field") == Some(VALUES_FIELD))?;
    let data = r.child("x").and_then(|x| x.attr_u32("v"))? as usize;
    let mut scope = Vec::new();
    for r in refs.kids("reference").filter(|r| r.attr("field") != Some(VALUES_FIELD)) {
        let xs: Vec<&El> = r.kids("x").collect();
        match (r.attr_u32("field"), xs.as_slice()) {
            (Some(f), [x]) if !r.flag("byPosition", false) && !r.flag("relative", false) => match x.attr_u32("v") {
                Some(v) => scope.push((f as usize, v as usize)),
                None => return Some(Err(())),
            },
            _ => return Some(Err(())),
        }
    }
    Some(Ok((data, scope)))
}

/// (source column name, date grouping) of a cache field used on an axis.
fn field_ref(cx: &mut Ctx<'_>, cache: &CacheIn, i: usize) -> Option<(String, PivotDateGroup)> {
    let f = cache.fields.get(i)?;
    if f.formula.is_some() {
        cx.warn("calculated PivotTable fields are not supported");
        return None;
    }
    if let Some(name) = &f.grouped {
        return Some((name.clone(), PivotDateGroup::None));
    }
    match &f.group {
        Some((base, by, _)) => {
            let by = match by {
                Some(b) => *b,
                None => {
                    cx.warn(format!("PivotTable grouping of \"{}\" is not supported; the field is ungrouped", f.name));
                    PivotDateGroup::None
                }
            };
            let base_name = if f.database { f.name.clone() } else { base.and_then(|b| cache.fields.get(b))?.name.clone() };
            Some((base_name, by))
        }
        None if !f.database => {
            cx.warn(format!("PivotTable field \"{}\" (grouped items) is not supported", f.name));
            None
        }
        None => Some((f.name.clone(), PivotDateGroup::None)),
    }
}

fn read_table(cx: &mut Ctx<'_>, x: &El, cache: &CacheIn, id: u32) -> Option<PivotTable> {
    let mut pt = PivotTable { id, ..PivotTable::default() };
    if let Some(n) = x.attr("name").filter(|n| !n.trim().is_empty()) {
        pt.name = n.to_string();
    } else {
        pt.name = format!("PivotTable{id}");
    }
    pt.source = cache.source.clone();
    let Some(loc) = x.child("location").and_then(|l| l.attr("ref")).and_then(|r| RangeRef::parse(&r.replace('$', ""))) else {
        cx.warn(format!("PivotTable \"{}\" has no valid location; kept as plain cells", pt.name));
        return None;
    };
    // Field lists are capped, and a field is used once (Excel puts a field on one axis, once):
    // each use walks the field's items.
    // A list cut at the cap is reported, so an incomplete PivotTable can be told apart.
    let mut truncated = false;
    let pfs: Vec<&El> = x.child("pivotFields").map(|p| capped(p.kids("pivotField"), &mut truncated)).unwrap_or_default();
    let pf = |i: usize| pfs.get(i).copied();
    let mut used_fields = std::collections::HashSet::new();
    let mut idx_list = |name: &str, attr: &str| -> Vec<i64> {
        x.child(name)
            .map(|e| capped(e.children.iter().filter_map(|f| f.attr_i64(attr)).filter(|&i| i < 0 || used_fields.insert(i)), &mut truncated))
            .unwrap_or_default()
    };
    let row_x = idx_list("rowFields", "x");
    let col_x = idx_list("colFields", "x");
    let mut page_fields = std::collections::HashSet::new();
    let pages: Vec<&El> = x
        .child("pageFields")
        .map(|p| capped(p.kids("pageField").filter(|f| f.attr_i64("fld").is_none_or(|i| page_fields.insert(i))), &mut truncated))
        .unwrap_or_default();

    // Layout from the first axis field (pivotField defaults: compact and outline on).
    let first_axis = row_x.iter().chain(col_x.iter()).find(|i| **i >= 0).and_then(|i| pf(*i as usize));
    let (compact, outline) = match first_axis {
        Some(f) => (f.flag("compact", true), f.flag("outline", true)),
        None => (x.flag("compact", true), x.flag("outline", false)),
    };
    pt.layout = if compact {
        PivotLayout::Compact
    } else if outline {
        PivotLayout::Outline
    } else {
        PivotLayout::Tabular
    };
    if let Some(f) = first_axis {
        pt.subtotals = x14_ext(x, EXT_XPDL_TABLE)
            .and_then(|e| e.attr("EnabledSubtotalsDefault"))
            .map_or_else(|| field_subtotals(f), |v| v == "1" || v.eq_ignore_ascii_case("true"));
        pt.subtotals_top = f.flag("subtotalTop", true);
    }
    pt.grand_totals_rows = x.flag("colGrandTotals", true);
    pt.grand_totals_cols = x.flag("rowGrandTotals", true);
    pt.show_headers = x.flag("showHeaders", true);
    pt.enable_show_details = x.flag("enableDrill", true);
    pt.style = x.child("pivotTableStyleInfo").and_then(|s| s.attr("name")).unwrap_or("").to_string();
    let caption = |a: &str| x.attr(a).filter(|c| !c.is_empty()).map(str::to_string);
    pt.row_header_caption = caption("rowHeaderCaption");
    pt.col_header_caption = caption("colHeaderCaption");
    pt.data_caption = caption("dataCaption").filter(|c| c != "Values");
    pt.grand_total_caption = caption("grandTotalCaption");
    pt.empty_caption = caption("missingCaption").filter(|_| x.flag("showMissing", true));
    pt.error_caption = x.flag("showError", false).then(|| x.attr("errorCaption").unwrap_or_default().to_string());
    pt.show_values_row = !x14_ext(x, EXT_X14_TABLE).is_some_and(|e| e.flag("hideValuesRow", false));
    pt.classic_layout = x.flag("gridDropZones", false);
    if x.child("calculatedItems").is_some() || x.path(&["filters", "filter"]).is_some() {
        cx.warn(format!("PivotTable \"{}\": calculated items and label/value filters are not supported", pt.name));
    }

    let mut filters: Vec<PivotFilter> = Vec::new();

    // Per axis field (in rows-then-columns order): its cache field and its sort by value.
    let mut sort_by: Vec<Option<AutoSort>> = Vec::new();
    let mut axis_ix: Vec<usize> = Vec::new();
    let table_subtotals = pt.subtotals;
    // Lower-cased names of the fields already filtered on an axis, the first of which wins (as
    // `same` compares them): scanning the filters for each field would be quadratic.
    let mut axis_filtered: std::collections::HashSet<String> = std::collections::HashSet::new();
    // (fields, position of Σ Values (`-2`) among them)
    let mut axis = |cx: &mut Ctx<'_>, list: &[i64], filters: &mut Vec<PivotFilter>| -> (Vec<PivotField>, Option<usize>) {
        let mut v = Vec::new();
        let mut values_at = None;
        for &i in list {
            if i == -2 {
                values_at = Some(v.len());
                continue;
            }
            if i < 0 {
                continue;
            }
            let i = i as usize;
            let Some((name, group)) = field_ref(cx, cache, i) else { continue };
            let labels: &[String] = cache.fields.get(i).map(|f| f.labels()).unwrap_or(&[]);
            let mut f = PivotField { source_col: name.clone(), date_group: group, sort: PivotSort::None, ..PivotField::default() };
            let mut by = None;
            if let Some(e) = pf(i) {
                f.sort = match e.attr("sortType") {
                    Some("ascending") => PivotSort::Asc,
                    Some("descending") => PivotSort::Desc,
                    _ => PivotSort::None,
                };
                by = auto_sort_scope(e);
                f.caption = e.attr("name").filter(|n| !n.is_empty()).map(str::to_string);
                // The field of a coarser date grouping has a name of its own in the cache.
                if f.caption.is_none() && group != PivotDateGroup::None {
                    f.caption = cache.fields.get(i).filter(|c| !c.database && c.name != group.caption()).map(|c| c.name.clone());
                }
                let custom = has_custom_subtotals(e);
                if custom {
                    cx.warn(format!("PivotTable field \"{name}\": custom subtotal functions are not supported; it shows the automatic subtotal"));
                }
                let shown = cache.fields.get(i).and_then(FieldIn::shown);
                f.caption = f.caption.take().or_else(|| shown.map(str::to_string));
                f.show_empty = e.flag("showAll", true);
                let own = field_subtotals(e);
                f.subtotal = (own != table_subtotals).then_some(own);
                f.repeat_labels = x14_ext(e, EXT_X14_FIELD).is_some_and(|x| x.flag("fillDownLabels", false));
                if group == PivotDateGroup::None {
                    f.number_format = e
                        .attr_u32("numFmtId")
                        .filter(|id| *id != 0)
                        .and_then(|id| cx.num_fmts.get(&id).cloned().or_else(|| crate::tables::builtin_format(id).map(str::to_string)));
                }
                let items = items_of(e);
                let lab = |it: &El| it.attr_u32("x").and_then(|k| labels.get(k as usize)).cloned();
                f.collapsed_items = items.iter().filter(|it| !it.flag("sd", true)).filter_map(|it| lab(it)).collect();
                f.item_captions = renamed_items(e, labels);
                for (label, own) in cache.fields.get(i).into_iter().flat_map(|f| &f.local) {
                    if f.item_captions.iter().all(|(l, _)| l != label) {
                        f.item_captions.push((label.clone(), own.clone()));
                    }
                }
                // A date group holds the blank cells in its first item, before the first date.
                let base = cache.fields.get(i).and_then(|f| f.group.as_ref()?.0).unwrap_or(i);
                let blank = group != PivotDateGroup::None && cache.fields.get(base).is_some_and(|f| f.blank);
                if let Some(first) = labels.first().filter(|l| blank && l.starts_with('<')) {
                    f.item_captions.push(("(blank)".into(), first.clone()));
                }
                // Not auto-sorted: the `<items>` list fixes the order, even when it happens to be
                // cache order (new items follow it). The engine shows date groups in date order,
                // so they keep a list only when it was reordered.
                let xs: Vec<u32> = items.iter().filter_map(|it| it.attr_u32("x")).collect();
                let reordered = xs.windows(2).any(|w| w[0] > w[1]);
                if f.sort == PivotSort::None && ((group == PivotDateGroup::None && shown.is_none()) || reordered) {
                    f.item_order = items.iter().filter_map(|it| lab(it)).collect();
                }
                if items.iter().any(|it| it.flag("h", false)) && axis_filtered.insert(name.to_lowercase()) {
                    let shown: Vec<String> = items.iter().filter(|it| !it.flag("h", false)).filter_map(|it| lab(it)).collect();
                    filters.push(PivotFilter { source_col: name.clone(), selected: Some(shown), ..PivotFilter::default() });
                }
            }
            sort_by.push(by);
            axis_ix.push(i);
            v.push(f);
        }
        (v, values_at)
    };
    let mut page_filters = Vec::new();
    for p in &pages {
        let Some(i) = p.attr_i64("fld").filter(|i| *i >= 0).map(|i| i as usize) else { continue };
        let Some((name, _)) = field_ref(cx, cache, i) else { continue };
        let labels: &[String] = cache.fields.get(i).map(|f| f.labels()).unwrap_or(&[]);
        // `item` counts the field's items, in the order they are listed, which name the labels.
        let selected = if let Some(k) = p.attr_u32("item") {
            let listed = pf(i).map(items_of).unwrap_or_default();
            let x = if listed.is_empty() { Some(k) } else { listed.get(k as usize).and_then(|it| it.attr_u32("x")) };
            x.and_then(|x| labels.get(x as usize)).map(|l| vec![l.clone()])
        } else {
            pf(i).and_then(|e| {
                let items = items_of(e);
                items.iter().any(|it| it.flag("h", false)).then(|| {
                    items
                        .iter()
                        .filter(|it| !it.flag("h", false))
                        .filter_map(|it| it.attr_u32("x").and_then(|k| labels.get(k as usize)).cloned())
                        .collect()
                })
            })
        };
        let shown = || cache.fields.get(i).and_then(FieldIn::shown);
        let caption = pf(i).and_then(|e| e.attr("name")).filter(|n| !n.is_empty()).or_else(shown).map(str::to_string);
        let item_captions = pf(i).map(|e| renamed_items(e, labels)).unwrap_or_default();
        page_filters.push(PivotFilter { source_col: name, selected, caption, item_captions, off_report: false });
    }
    // A field in no area still filters by its hidden items, as a slicer sets them.
    let placed: std::collections::HashSet<i64> = row_x.iter().chain(&col_x).copied().chain(pages.iter().filter_map(|p| p.attr_i64("fld"))).collect();
    for (i, e) in x.child("pivotFields").into_iter().flat_map(|f| f.kids("pivotField")).take(MAX_FIELDS).enumerate() {
        let hidden = |it: &&El| it.flag("h", false);
        if placed.contains(&(i as i64)) || !items_of(e).iter().any(hidden) {
            continue;
        }
        let Some((name, PivotDateGroup::None)) = field_ref(cx, cache, i) else { continue };
        let labels: &[String] = cache.fields.get(i).map(|f| f.labels()).unwrap_or(&[]);
        let shown = items_of(e).iter().filter(|it| !hidden(it)).filter_map(|it| labels.get(it.attr_u32("x")? as usize).cloned()).collect();
        page_filters.push(PivotFilter { source_col: name, selected: Some(shown), off_report: true, ..PivotFilter::default() });
    }
    let mut axis_filters = Vec::new();
    let (rows, rows_values) = axis(cx, &row_x, &mut axis_filters);
    let (columns, cols_values) = axis(cx, &col_x, &mut axis_filters);
    pt.rows = rows;
    pt.columns = columns;
    // Σ Values: where its `-2` entry is, else `dataOnRows` and `dataPosition`; after the last
    // field by default. In Columns it always comes last, as the column layout puts it there.
    pt.values_on_rows = rows_values.is_some() || (cols_values.is_none() && x.flag("dataOnRows", false));
    pt.values_position =
        if pt.values_on_rows { rows_values.or_else(|| x.attr_u32("dataPosition").map(|p| p as usize)).filter(|p| *p < pt.rows.len()) } else { None };
    filters.extend(page_filters);
    filters.extend(axis_filters);
    pt.filters = filters;

    // Values.
    // dataFields position -> value index.
    let mut data_value: Vec<Option<usize>> = Vec::new();
    if let Some(df) = x.child("dataFields") {
        truncated |= df.kids("dataField").nth(MAX_FIELDS).is_some();
        for d in df.kids("dataField").take(MAX_FIELDS) {
            data_value.push(None);
            let Some(i) = d.attr_u32("fld").map(|i| i as usize) else { continue };
            let Some(f) = cache.fields.get(i) else { continue };
            let func = match d.attr("subtotal") {
                None => PivotFunc::Sum,
                Some(s) => func_from(s).unwrap_or_else(|| {
                    cx.warn(format!("PivotTable function {s} is not supported; using Sum"));
                    PivotFunc::Sum
                }),
            };
            let exts = || d.child("extLst").into_iter().flat_map(|l| l.kids("ext"));
            // GridCraft's marker for a Distinct Count written as Count; ignored when the subtotal
            // was changed to something else since.
            let distinct = exts()
                .filter(|e| e.attr("uri") == Some(EXT_GC_DATA_FIELD))
                .filter_map(|e| e.child("summary"))
                .any(|e| e.attr("func") == Some("distinctCount"));
            let func = if distinct && func == PivotFunc::Count { PivotFunc::DistinctCount } else { func };
            let ext = exts().filter_map(|e| e.child("dataField")).find_map(|e| e.attr("pivotShowAs").map(str::to_string));
            let show_as = match (ext.as_deref(), d.attr("showDataAs")) {
                (Some("rankDescending"), _) => PivotShowAs::Rank,
                (Some(other), _) => {
                    cx.warn(format!("PivotTable show-values-as {other} is not supported"));
                    PivotShowAs::Normal
                }
                (None, None | Some("normal")) => PivotShowAs::Normal,
                (None, Some("percentOfTotal")) => PivotShowAs::PercentOfGrandTotal,
                (None, Some("percentOfCol")) => PivotShowAs::PercentOfColumnTotal,
                (None, Some("percentOfRow")) => PivotShowAs::PercentOfRowTotal,
                (None, Some("runTotal")) => PivotShowAs::RunningTotal,
                (None, Some(other)) => {
                    cx.warn(format!("PivotTable show-values-as {other} is not supported"));
                    PivotShowAs::Normal
                }
            };
            let number_format = d
                .attr_u32("numFmtId")
                .filter(|id| *id != 0)
                .and_then(|id| cx.num_fmts.get(&id).cloned().or_else(|| crate::tables::builtin_format(id).map(str::to_string)));
            let name = d.attr("name").map(str::to_string).unwrap_or_else(|| format!("{} of {}", func_caption(func), f.name));
            if let Some(last) = data_value.last_mut() {
                *last = Some(pt.values.len());
            }
            pt.values.push(PivotValue { source_col: f.name.clone(), func, name, show_as, number_format });
        }
    }
    // Sort scopes: each reference must name an item of a field on the other axis.
    let n_rows = pt.rows.len();
    let keys: Vec<(String, PivotDateGroup)> = pt.rows.iter().chain(pt.columns.iter()).map(|f| (f.source_col.clone(), f.date_group)).collect();
    let item_label = |j: usize, x: usize| -> Option<String> {
        let k = items_of(pf(j)?).get(x)?.attr_u32("x")?;
        cache.fields.get(j)?.labels().get(k as usize).cloned()
    };
    let mut sorts: Vec<Option<(usize, Vec<PivotScopeItem>)>> = Vec::with_capacity(sort_by.len());
    for (p, by) in sort_by.into_iter().enumerate() {
        let others = if p < n_rows { n_rows..keys.len() } else { 0..n_rows };
        let resolved = by.map(|by| {
            let (d, refs) = by?;
            let scope = refs
                .into_iter()
                .map(|(j, x)| {
                    let k = others.clone().find(|k| axis_ix.get(*k) == Some(&j)).ok_or(())?;
                    let (source_col, date_group) = keys.get(k).cloned().ok_or(())?;
                    Ok(PivotScopeItem { source_col, date_group, item: item_label(j, x).ok_or(())? })
                })
                .collect::<Result<Vec<_>, ()>>()?;
            Ok((d, scope))
        });
        if matches!(resolved, Some(Err(()))) {
            cx.warn(format!(
                "PivotTable \"{}\": a sort by value of \"{}\" has a scope that is not supported; it sorts by the label",
                pt.name,
                keys.get(p).map(|k| k.0.as_str()).unwrap_or("")
            ));
        }
        sorts.push(resolved.and_then(Result::ok));
    }
    let values = &pt.values;
    for (f, by) in pt.rows.iter_mut().chain(pt.columns.iter_mut()).zip(sorts) {
        let Some((d, scope)) = by else { continue };
        f.sort_by = data_value.get(d).copied().flatten().and_then(|v| values.get(v)).map(|v| v.name.clone());
        if f.sort_by.is_some() {
            f.sort_scope = scope;
        }
    }

    // Calculated fields of the cache (each PivotTable on it can use them); the first of a
    // lower-cased name wins, looked up in a set rather than by scanning the fields kept so far.
    let mut calc_names: std::collections::HashSet<String> = pt.calculated_fields.iter().map(|c| c.name.to_lowercase()).collect();
    for f in &cache.fields {
        if let Some(formula) = &f.formula
            && !f.name.trim().is_empty()
            && calc_names.insert(f.name.to_lowercase())
        {
            let formula = formula.trim();
            let formula = if formula.starts_with('=') { formula.to_string() } else { format!("={formula}") };
            pt.calculated_fields.push(PivotCalcField { name: f.name.clone(), formula });
        }
    }

    if truncated {
        cx.warn(format!("PivotTable \"{}\": field lists past {MAX_FIELDS} entries were dropped; the table is incomplete", pt.name));
    }
    if pt.columns.is_empty() && pt.values.len() > 1 && !pt.values_on_rows {
        pt.values_row = x.child("location").and_then(|l| l.attr_u32("firstDataRow")).map(|n| n > 1);
    }
    pt.not_modelled = not_modelled(x, cache, pt.layout).map(str::to_string);
    // The groups that it uses, with those that they are made from.
    let axes = pt.rows.iter().chain(&pt.columns).map(|f| f.source_col.as_str());
    let mut needed: Vec<&str> = axes.chain(pt.filters.iter().map(|f| f.source_col.as_str())).collect();
    let mut groups: Vec<PivotGroups> = vec![];
    for g in cache.groups.iter().rev() {
        if needed.contains(&g.name.as_str()) {
            needed.push(&g.base);
            groups.insert(0, g.clone());
        }
    }
    pt.groups = groups;
    pt.anchor = loc.start;
    let grand = |list: &str| x.child(list).is_some_and(|l| l.kids("i").last().is_some_and(|i| i.attr("t") == Some("grand")));
    pt.shape = x.child("location").and_then(|l| {
        Some(PivotShape {
            header_rows: l.attr_u32("firstDataRow")?,
            label_cols: l.attr_u32("firstDataCol")?,
            grand_row: grand("rowItems"),
            grand_col: grand("colItems"),
            values: pt.values.clone(),
        })
    });
    let above = if pages.is_empty() { 0 } else { pages.len() as u32 + 1 };
    pt.last_range = Some(RangeRef::new(CellRef::new(loc.start.row.saturating_sub(above), loc.start.col), loc.end));
    pt.cache_fields = cache.fields.iter().filter(|f| f.database).map(|f| f.name.clone()).collect();
    Some(pt)
}

/// The first [`MAX_FIELDS`] items; sets `truncated` when there were more.
fn capped<T>(items: impl Iterator<Item = T>, truncated: &mut bool) -> Vec<T> {
    let mut v: Vec<T> = items.take(MAX_FIELDS.saturating_add(1)).collect();
    if v.len() > MAX_FIELDS {
        v.truncate(MAX_FIELDS);
        *truncated = true;
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_groups_are_known_in_the_language_of_their_file() {
        let of = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (items, own) = date_names(Some(PivotDateGroup::Quarters), of(&["<01/01/2024", "Trim.1", "Qtr2", "Trim.3", "Trim.4", ">31/12/2024"]));
        assert_eq!(items, of(&["<01/01/2024", "Qtr1", "Qtr2", "Qtr3", "Qtr4", ">31/12/2024"]));
        assert_eq!(own, [("Qtr1", "Trim.1"), ("Qtr3", "Trim.3"), ("Qtr4", "Trim.4")].map(|(a, b)| (a.to_string(), b.to_string())));
        // Not one for each of the year: they stay as they are.
        assert_eq!(date_names(Some(PivotDateGroup::Months), of(&["<", "ene", ">"])), (of(&["<", "ene", ">"]), vec![]));
    }

    #[test]
    fn the_groups_of_items_are_read() {
        let cache = br#"<cacheFields>
            <cacheField name="Age"><sharedItems/><fieldGroup base="0"><rangePr autoStart="0" autoEnd="0" startNum="10" endNum="25" groupInterval="5"/>
                <groupItems><s v="&lt;10 or (blank)"/><s v="10-14"/><s v="15-19"/><s v="20-25"/><s v="&gt;25"/></groupItems></fieldGroup></cacheField>
            <cacheField name="Town"><sharedItems><s v="Vigo"/><n v="3"/><m/></sharedItems><fieldGroup par="2"/></cacheField>
            <cacheField name="Town2" databaseField="0"><fieldGroup base="1"><discretePr><x v="1"/><x v="1"/><x v="0"/></discretePr>
                <groupItems><m/><s v="Group1"/></groupItems></fieldGroup></cacheField>
            <cacheField name="Size"><sharedItems/><fieldGroup base="3"><rangePr startNum="0" endNum="8" groupInterval="5"/>
                <groupItems><s v="&lt;0"/><s v="de 0 a 4"/><s v="de 5 a 9"/><s v="&gt;10"/></groupItems></fieldGroup></cacheField>
        </cacheFields>"#;
        let mut fields: Vec<FieldIn> =
            ["Age", "Town", "Town2", "Size"].map(|name| FieldIn { name: name.into(), database: name != "Town2", ..FieldIn::default() }).into();
        let groups = groups_of(&crate::xml::parse(cache).unwrap(), &mut fields, DateSystem::default());
        let numbers = PivotGroupBy::Numbers { start: Some(10.0), end: Some(25.0), by: 5.0, whole: true, blank: " or (blank)".into() };
        let group = Value::text("Group1");
        let chosen = PivotGroupBy::Items(vec![(Value::text("Vigo"), group.clone()), (Value::Number(3.0), group), (Value::Empty, Value::Empty)]);
        let of = |name: &str, base: &str, by| PivotGroups { name: name.into(), base: base.into(), by };
        // Those of Size have names that we wouldn't give.
        assert_eq!(groups, [of("Age (grouped)", "Age", numbers), of("Town2", "Town", chosen)]);
        assert_eq!(fields.iter().map(|f| f.grouped.as_deref()).collect::<Vec<_>>(), [Some("Age (grouped)"), None, Some("Town2"), None]);
    }
}
