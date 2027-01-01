//! What an edited PivotTable keeps of its original definition. One that no longer is as it was
//! read is written from the model (`write`), which doesn't hold everything: the formats of parts of
//! the report, those of its charts, the stripes of its style and the options without a command
//! are carried over from the original part, with the fields and items they name where they are now.

use std::collections::HashMap;

use gridcraft_model::{PivotDateGroup, PreservedPart, PreservedPivot, Workbook};

use super::report;
use super::write::Cache;
use super::{group_by_name, same};
use crate::package::normalize;
use crate::passthrough::{Attrs, edit, set};
use crate::xml::{self, El, esc_attr};

/// Options of the PivotTable that the model doesn't hold. A file that doesn't say one has its
/// default, so those in [`TABLE_WRITTEN`], which `write` gives a value, are then left out.
const TABLE: &[&str] = &[
    "showError",
    "errorCaption",
    "showMissing",
    "pageStyle",
    "pivotTableStyle",
    "vacatedStyle",
    "tag",
    "asteriskTotals",
    "showItems",
    "editData",
    "disableFieldList",
    "showCalcMbrs",
    "visualTotals",
    "showMultipleLabel",
    "showDataDropDown",
    "showDrill",
    "printDrill",
    "showMemberPropertyTips",
    "showDataTips",
    "enableWizard",
    "enableFieldProperties",
    "preserveFormatting",
    "pageWrap",
    "pageOverThenDown",
    "subtotalHiddenItems",
    "fieldPrintTitles",
    "mergeItem",
    "showDropZones",
    "showEmptyRow",
    "showEmptyCol",
    "published",
    "immersive",
    "chartFormat",
    "fieldListSortAscending",
    "mdxSubqueries",
    "customListSort",
    "autoFormatId",
];
const TABLE_WRITTEN: &[&str] = &[
    "applyNumberFormats",
    "applyBorderFormats",
    "applyFontFormats",
    "applyPatternFormats",
    "applyAlignmentFormats",
    "applyWidthHeightFormats",
    "useAutoFormatting",
    "itemPrintTitles",
    "indent",
    "multipleFieldFilters",
];
/// The same for a field, and for one that isn't on the report, whose own settings the model hasn't.
const FIELD: &[&str] = &[
    "dataSourceSort",
    "dragOff",
    "dragToCol",
    "dragToData",
    "dragToPage",
    "dragToRow",
    "hideNewItems",
    "includeNewItemsInFilter",
    "insertPageBreak",
    "itemPageCount",
    "multipleItemSelectionAllowed",
    "nonAutoSortDefault",
    "showDropDowns",
];
const FIELD_OFF_REPORT: &[&str] = &["name", "sortType"];
const FIELD_OFF_REPORT_WRITTEN: &[&str] = &["numFmtId", "showAll"];
const STYLE_WRITTEN: &[&str] = &["showRowHeaders", "showColHeaders", "showRowStripes", "showColStripes", "showLastColumn"];
/// The versions of a definition, which go with those of its cache.
const VERSIONS: &[&str] = &["createdVersion", "updatedVersion", "minRefreshableVersion"];
/// Where the parts of the report are, which stays while its fields do.
const PLACE: &[&str] = &["firstHeaderRow", "firstDataRow", "firstDataCol"];

/// The field number that stands for the value fields.
const VALUES: &str = "4294967294";

/// The original of an edited PivotTable.
pub struct Original {
    table: El,
    fields: Vec<report::Field>,
    /// Grouping of each field, and the field it groups.
    groups: Vec<(Option<String>, Option<usize>)>,
    /// The differential formats as the written file numbers them, by their number in the original.
    dxfs: HashMap<u32, u32>,
    /// Codes of the number formats it refers to.
    pub num_fmts: Vec<(u32, String)>,
}

impl Original {
    /// Notes the formats the original refers to, which go in the styles part with the others.
    pub fn new(wb: &Workbook, k: &PreservedPivot, mut dxf_id: impl FnMut(&gridcraft_model::Style) -> u32) -> Option<Original> {
        let cache: &PreservedPart = wb.preserved.as_deref()?.parts.iter().find(|p| normalize(&p.name) == normalize(&k.cache))?;
        let cache = xml::parse(&cache.data).ok()?;
        let groups = cache.child("cacheFields")?.kids("cacheField").map(|f| {
            let g = f.child("fieldGroup");
            let by = g.and_then(|g| g.child("rangePr")).and_then(|r| r.attr("groupBy")).map(str::to_string);
            (by, g.and_then(|g| g.attr_u32("base")).map(|b| b as usize))
        });
        Some(Original {
            table: xml::parse(&k.part.data).ok()?,
            groups: groups.collect(),
            fields: report::fields(&cache, wb.date_system),
            dxfs: k.part.dxfs.iter().map(|(id, style)| (*id, dxf_id(style))).collect(),
            num_fmts: k.part.num_fmts.clone(),
        })
    }

    /// `written`, the definition made from the model with the cache `c`, with what it lacks of
    /// the original. `same_cache` when `c` is the one it had. `fmt_id` gives the number of a number
    /// format's code.
    pub(super) fn carry(&self, written: String, c: &Cache, same_cache: bool, fmt_id: &dyn Fn(&str) -> Option<u32>) -> String {
        self.carried(&written, c, same_cache, fmt_id).unwrap_or(written)
    }

    fn carried(&self, written: &str, c: &Cache, same_cache: bool, fmt_id: &dyn Fn(&str) -> Option<u32>) -> Option<String> {
        let new = xml::parse(written.as_bytes()).ok()?;
        let map = Places::new(self, &new, c);
        let (old_fields, new_fields) = (pivot_fields(&self.table), pivot_fields(&new));
        let mut of_new = vec![None; new_fields.len()];
        for (old, to) in map.fields.iter().enumerate() {
            if let Some(slot) = to.and_then(|to| of_new.get_mut(to)) {
                *slot = old_fields.get(old).copied();
            }
        }
        let num_fmt = |id: &str| {
            let id: u32 = id.trim().parse().ok()?;
            let code = self.num_fmts.iter().find(|(old, _)| *old == id);
            Some(code.map_or(Some(id), |(_, code)| fmt_id(code))?.to_string())
        };
        let same_place = map.same_report(&self.table, &new);
        let mut field = 0;
        let out = edit(written.as_bytes(), &mut |name, attrs| {
            let has = |attrs: &Attrs, k: &str| attrs.iter().any(|(n, _)| n == k);
            match name {
                // Those in the extensions have the same names, and none of these attributes.
                "pivotTableDefinition" if has(attrs, "cacheId") => {
                    add(attrs, &self.table, TABLE);
                    replace(attrs, &self.table, TABLE_WRITTEN);
                    if same_cache {
                        replace(attrs, &self.table, VERSIONS);
                    }
                }
                "location" if same_place => {
                    if let Some(l) = self.table.child("location") {
                        replace(attrs, l, PLACE);
                    }
                }
                "pivotField" if has(attrs, "showAll") => {
                    let old = of_new.get(field).copied().flatten();
                    let listed = new_fields.get(field).is_some_and(|f| f.child("items").is_some());
                    field += 1;
                    let Some(old) = old else { return true };
                    add(attrs, old, FIELD);
                    if !has(attrs, "axis") {
                        add(attrs, old, FIELD_OFF_REPORT);
                        replace(attrs, old, FIELD_OFF_REPORT_WRITTEN);
                        // The list of items has the subtotal or not.
                        if !listed {
                            replace(attrs, old, &["defaultSubtotal"]);
                        }
                        if let Some((_, id)) = attrs.iter_mut().find(|(k, _)| k == "numFmtId")
                            && let Some(new) = num_fmt(id)
                        {
                            *id = new;
                        }
                    }
                }
                "pivotTableStyleInfo" => {
                    if let Some(style) = self.table.child("pivotTableStyleInfo") {
                        replace(attrs, style, STYLE_WRITTEN);
                    }
                }
                _ => {}
            }
            true
        })?;
        let out = String::from_utf8(out).ok()?;
        let mut formats = String::new();
        for (list, item) in [("formats", "format"), ("chartFormats", "chartFormat")] {
            let kept: Vec<String> = self.table.child(list).into_iter().flat_map(|l| l.kids(item)).filter_map(|f| self.format(f, &map)).collect();
            if !kept.is_empty() {
                formats.push_str(&format!("<{list} count=\"{}\">{}</{list}>", kept.len(), kept.concat()));
            }
        }
        let (head, rest) = out.split_once("<pivotTableStyleInfo")?;
        Some(format!("{head}{formats}<pivotTableStyleInfo{rest}"))
    }

    /// A format with its fields, items and style where they are now. `None` when it is of something
    /// the report no longer has.
    fn format(&self, f: &El, map: &Places) -> Option<String> {
        let mut f = f.clone();
        if let Some((_, id)) = f.attrs.iter_mut().find(|(k, _)| k == "dxfId") {
            *id = self.dxfs.get(&id.trim().parse().ok()?)?.to_string();
        }
        for area in f.children.iter_mut().filter(|e| e.name == "pivotArea") {
            map.area(area)?;
        }
        f.children.retain(|e| e.name == "pivotArea");
        Some(text(&f))
    }
}

pub(super) fn pivot_fields(table: &El) -> Vec<&El> {
    table.child("pivotFields").map(|f| f.kids("pivotField").collect()).unwrap_or_default()
}

fn add(attrs: &mut Attrs, from: &El, names: &[&str]) {
    for name in names {
        if let Some(v) = from.attr(name).filter(|_| !attrs.iter().any(|(k, _)| k == name)) {
            set(attrs, name, v);
        }
    }
}

fn replace(attrs: &mut Attrs, from: &El, names: &[&str]) {
    attrs.retain(|(k, _)| !names.contains(&k.as_str()));
    add(attrs, from, names);
}

/// An element without text of the definition's own namespace.
fn text(e: &El) -> String {
    let attrs: String = e.attrs.iter().map(|(k, v)| format!(" {k}=\"{}\"", esc_attr(v))).collect();
    if e.children.is_empty() {
        return format!("<{}{attrs}/>", e.name);
    }
    format!("<{}{attrs}>{}</{}>", e.name, e.children.iter().map(text).collect::<String>(), e.name)
}

/// Where the fields and items of the original are in the written definition.
struct Places {
    /// By field of the original.
    fields: Vec<Option<usize>>,
    /// By field of the original: where each of its listed items is now.
    listed: Vec<Vec<Option<usize>>>,
    /// The same for the items of the cache.
    cached: Vec<Vec<Option<usize>>>,
    values: Vec<Option<usize>>,
    /// The fields of each axis, as the definition names them.
    axes: Vec<(&'static str, Vec<Option<i64>>)>,
}

impl Places {
    fn new(old: &Original, new: &El, c: &Cache) -> Places {
        let by_name = |name: &str| c.fields.iter().position(|f| same(&f.name, name));
        let fields: Vec<Option<usize>> = old
            .fields
            .iter()
            .zip(&old.groups)
            .enumerate()
            .map(|(i, (f, (by, base)))| match (by.as_deref(), base.filter(|b| *b != i)) {
                // A grouping beside the field of the dates: its name is the one of that field.
                (Some(by), Some(_)) => {
                    let base = by_name(&f.name)?;
                    c.fields.iter().position(|g| g.group.as_ref().is_some_and(|g| g.base == base && group_by_name(g.by) == by))
                }
                _ => by_name(&f.name),
            })
            .collect();
        let (old_fields, new_fields) = (pivot_fields(&old.table), pivot_fields(new));
        let items = |f: Option<&&El>| -> Vec<(Option<u32>, Option<String>)> {
            let items = f.and_then(|f| f.child("items"));
            items.map(|l| l.kids("item").map(|i| (i.attr_u32("x"), i.attr("t").map(str::to_string))).collect()).unwrap_or_default()
        };
        let (mut listed, mut cached) = (vec![], vec![]);
        for (i, to) in fields.iter().enumerate() {
            let Some((to, f)) = to.and_then(|to| Some((to, c.fields.get(to)?))) else {
                listed.push(vec![]);
                cached.push(vec![]);
                continue;
            };
            let old_items = old.fields.get(i).map(|f| f.items.as_slice()).unwrap_or_default();
            let by = old.groups.get(i).and_then(|g| g.0.as_deref());
            let now: Vec<Option<usize>> = match &f.group {
                // Months, quarters and days have their place whatever the file calls them.
                Some(g) if g.by != PivotDateGroup::Years && by == Some(group_by_name(g.by)) => {
                    (0..old_items.len()).map(|x| (x < g.items.len()).then_some(x)).collect()
                }
                _ => {
                    let labels = f.item_labels();
                    let places: HashMap<String, usize> = labels.iter().enumerate().rev().map(|(x, l)| (l.plain.to_lowercase(), x)).collect();
                    old_items.iter().map(|(label, _)| places.get(&label.to_lowercase()).copied()).collect()
                }
            };
            let list = items(new_fields.get(to));
            let data: HashMap<usize, usize> =
                list.iter().enumerate().filter_map(|(v, (x, t))| x.filter(|_| t.is_none()).map(|x| (x as usize, v))).collect();
            let places = items(old_fields.get(i)).into_iter().map(|(x, t)| match t.filter(|t| t != "data") {
                Some(t) => list.iter().position(|(_, o)| o.as_deref() == Some(t.as_str())),
                None => data.get(&now.get(x.unwrap_or(0) as usize).copied().flatten()?).copied(),
            });
            listed.push(places.collect());
            cached.push(now);
        }
        let named = |t: &El| -> Vec<(Option<usize>, String, String)> {
            let list = t.child("dataFields").map(|d| d.kids("dataField").collect::<Vec<_>>()).unwrap_or_default();
            let text = |d: &El, k: &str| d.attr(k).unwrap_or_default().to_string();
            list.iter().map(|d| (d.attr_u32("fld").map(|f| f as usize), text(d, "subtotal"), text(d, "name"))).collect()
        };
        let now = named(new);
        let values = named(&old.table).into_iter().map(|(fld, func, name)| {
            let fld = fld.and_then(|f| fields.get(f).copied().flatten());
            let of = |n: &&(Option<usize>, String, String)| n.0 == fld && fld.is_some();
            let place = |is: &dyn Fn(&(Option<usize>, String, String)) -> bool| now.iter().position(|n| of(&n) && is(n));
            place(&|n| same(&n.2, &name)).or_else(|| place(&|n| n.1 == func))
        });
        let values = values.collect();
        let axes = [("axisRow", "rowFields", "field", "x"), ("axisCol", "colFields", "field", "x"), ("axisPage", "pageFields", "pageField", "fld")];
        let axes = axes
            .into_iter()
            .map(|(axis, list, item, attr)| (axis, new.child(list).into_iter().flat_map(|l| l.kids(item)).map(|f| f.attr_i64(attr)).collect()));
        Places { fields, listed, cached, values, axes: axes.collect() }
    }

    /// Whether the report has the fields it had, in the same places.
    fn same_report(&self, old: &El, new: &El) -> bool {
        let list = |t: &El, name: &str, item: &str, attr: &str, moved: bool| -> Vec<Option<i64>> {
            let to = |i: i64| if moved && i >= 0 { Some(self.fields.get(usize::try_from(i).ok()?).copied().flatten()? as i64) } else { Some(i) };
            t.child(name).into_iter().flat_map(|l| l.kids(item)).map(|f| f.attr_i64(attr).and_then(to)).collect()
        };
        let lists =
            [("rowFields", "field", "x"), ("colFields", "field", "x"), ("pageFields", "pageField", "fld"), ("dataFields", "dataField", "fld")];
        let looks = [("compact", true), ("outline", false), ("gridDropZones", false), ("showHeaders", true)];
        lists.iter().all(|(name, item, attr)| list(old, name, item, attr, true) == list(new, name, item, attr, false))
            && looks.iter().all(|(k, default)| old.flag(k, *default) == new.flag(k, *default))
    }

    /// Moves the fields and items a part of the report names. `None` when one is gone.
    fn area(&self, area: &mut El) -> Option<()> {
        let place = |field: &str| -> Option<String> {
            let Ok(i) = field.trim().parse::<usize>() else { return Some(field.to_string()) };
            if field.trim() == VALUES { Some(field.to_string()) } else { Some(self.fields.get(i).copied().flatten()?.to_string()) }
        };
        if let Some(field) = area.attr("field") {
            let new = place(field)?;
            // -2 is the value fields, which have no place in a list when there is only one.
            let number: i64 = new.parse().ok()?;
            let number = if new == VALUES { -2 } else { number };
            let on = self.axes.iter().find_map(|(axis, list)| Some((*axis, list.iter().position(|f| *f == Some(number))?)));
            // Its place on the axis, which the field must still be on. The button of one that
            // wasn't on any has no axis, and stays while it isn't.
            let at = match (area.attr("axis"), on) {
                (Some(a), Some((axis, at))) if a == axis || a == "axisValues" => Some(at),
                (None, Some((_, at))) => Some(at),
                (Some("axisValues") | None, None) => None,
                _ if number == -2 => None,
                _ => return None,
            };
            for (k, v) in &mut area.attrs {
                match k.as_str() {
                    "field" => v.clone_from(&new),
                    "fieldPosition" => {
                        if let Some(at) = at {
                            *v = at.to_string();
                        }
                    }
                    _ => {}
                }
            }
        }
        area.children.retain(|e| e.name == "references");
        let by_cache = area.flag("cacheIndex", false);
        for r in area.children.iter_mut().flat_map(|l| &mut l.children) {
            r.children.retain(|e| e.name == "x");
            let Some(field) = r.attr("field").map(str::to_string) else { continue };
            let new = place(&field)?;
            let places = if field.trim() == VALUES {
                &self.values
            } else {
                let number: i64 = new.parse().ok()?;
                self.axes.iter().find(|(_, list)| list.contains(&Some(number)))?;
                let i: usize = field.trim().parse().ok()?;
                (if by_cache { &self.cached } else { &self.listed }).get(i)?
            };
            let had = r.children.len();
            r.children.retain_mut(|x| {
                let to = x.attr_u32("v").and_then(|v| places.get(v as usize).copied().flatten());
                if let (Some(to), Some((_, v))) = (to, x.attrs.iter_mut().find(|(k, _)| k == "v")) {
                    *v = to.to_string();
                }
                to.is_some()
            });
            // Without items it would be of all of them.
            if had > 0 && r.children.is_empty() {
                return None;
            }
            let count = r.children.len();
            for (k, v) in &mut r.attrs {
                match k.as_str() {
                    "field" => v.clone_from(&new),
                    "count" => *v = count.to_string(),
                    _ => {}
                }
            }
        }
        Some(())
    }
}

/// The new cache definition `written` with the option of the original that says how many deleted items it keeps.
pub fn with_cache_options(written: String, wb: &Workbook, k: Option<&PreservedPivot>) -> String {
    let part = |k: &PreservedPivot| wb.preserved.as_deref()?.parts.iter().find(|p| normalize(&p.name) == normalize(&k.cache));
    let limit = k.and_then(part).and_then(|p| xml::parse(&p.data).ok()).and_then(|x| x.attr_u32("missingItemsLimit"));
    match limit {
        Some(n) => written.replacen("<pivotCacheDefinition ", &format!("<pivotCacheDefinition missingItemsLimit=\"{n}\" "), 1),
        None => written,
    }
}
