//! What is shown of the slicers and timelines that are kept with a sheet (see
//! [`crate::passthrough`]): their caption, their items and the colours of their style. The engine
//! draws them (its `control_look`). Of a timeline only its frame and caption are shown.

use std::collections::{BTreeMap, HashSet};

use gridcraft_core::Value;
use gridcraft_model::{Color, Fill, KeptSlicer, KeptSlicerItem, KeptSlicerItems, SlicerFace, SlicerLook, SlicerTarget, Style, Workbook};

use crate::pivot::CachesIn;
use crate::read::Ctx;
use crate::tables::EMU_PER_PX;
use crate::xml::{El, parse};

/// The most items of a slicer.
const MAX_ITEMS: usize = 100_000;
const GREY: Color = Color::Rgb(0x82_8282);

/// Fills in [`gridcraft_model::KeptObject::slicer`] of the kept slicers and timelines.
pub(crate) fn show(cx: &mut Ctx<'_>, wb: &mut Workbook, pivots: &CachesIn, styles_part: Option<&str>) {
    let Some(caches) = wb.preserved.clone().filter(|p| !p.slicer_caches.is_empty()) else { return };
    let styles = styles_part.and_then(|part| cx.optional_xml(part).ok().flatten());
    let mut fields = Fields { pivots, read: BTreeMap::new() };
    for i in 0..wb.sheets.len() {
        let Some(sheet) = wb.sheet(i) else { continue };
        let Some(kept) = sheet.preserved.clone().filter(|p| !p.slicers.is_empty()) else { continue };
        let listed: Vec<El> = kept.slicers.iter().filter_map(|p| parse(&p.data).ok()).flat_map(|x| x.children).collect();
        let elements = kept.drawing.as_deref().map(|d| d.elements.as_slice()).unwrap_or_default();
        let mut found = vec![];
        for (n, object) in sheet.kept_objects.iter().enumerate().filter(|(_, o)| !o.over) {
            let Some(name) = elements.get(object.element).and_then(|e| crate::passthrough::frames(&e.xml).into_iter().next()) else { continue };
            let Some(slicer) = listed.iter().find(|s| s.attr("name") == Some(name.as_str())) else { continue };
            let Some(cache) = slicer.attr("cache").and_then(|name| caches.slicer_caches.iter().find(|c| c.name == name)) else { continue };
            let Ok(x) = parse(&cache.part.data) else { continue };
            let items = match &cache.filters {
                target @ SlicerTarget::Table { .. } => {
                    let table = x.child("extLst").into_iter().flat_map(|l| l.kids("ext")).find_map(|e| e.child("tableSlicerCache"));
                    let descending = table.and_then(|t| t.attr("sortOrder")) == Some("descending");
                    KeptSlicerItems::Column { target: target.clone(), descending }
                }
                SlicerTarget::Pivots(_) => KeptSlicerItems::Listed(listed_items(cx, &x, &mut fields)),
            };
            found.push((n, shown(slicer, items, styles.as_ref(), cx)));
        }
        if found.is_empty() {
            continue;
        }
        let Some(sheet) = wb.sheet_mut(i) else { continue };
        for (n, slicer) in found {
            if let Some(o) = sheet.kept_objects.get_mut(n) {
                o.slicer = Some(Box::new(slicer));
            }
        }
    }
}

fn shown(slicer: &El, items: KeptSlicerItems, styles: Option<&El>, cx: &Ctx<'_>) -> KeptSlicer {
    let timeline = slicer.name == "timeline";
    let header = slicer.flag(if timeline { "showHeader" } else { "showCaption" }, true);
    KeptSlicer {
        caption: header.then(|| slicer.attr("caption").or_else(|| slicer.attr("name")).unwrap_or_default().to_string()),
        columns: slicer.attr_u32("columnCount").unwrap_or(1).clamp(1, 20_000),
        row: (slicer.attr_f64("rowHeight").unwrap_or(241_300.0) as f32 / EMU_PER_PX as f32).clamp(4.0, 2000.0),
        start: slicer.attr_u32("startItem").unwrap_or(0),
        items,
        look: look(slicer.attr("style"), styles, cx),
    }
}

/// The fields of the pivot caches by the id a slicer names them with, read once.
struct Fields<'a> {
    pivots: &'a CachesIn,
    read: BTreeMap<u32, Vec<El>>,
}

impl Fields<'_> {
    /// The fields of the cache `id`: of the one with that number in its extensions, or else of the
    /// one the workbook lists with it.
    fn of(&mut self, cx: &mut Ctx<'_>, id: u32) -> &[El] {
        if self.read.is_empty() {
            let mut listed = vec![];
            for (number, part) in self.pivots.parts() {
                let Ok(Some(mut x)) = cx.optional_xml(part) else { continue };
                let own = x.child("extLst").into_iter().flat_map(|l| l.kids("ext")).find_map(|e| e.child("pivotCacheDefinition"));
                let own = own.and_then(|d| d.attr_u32("pivotCacheId"));
                let fields = x.children.iter_mut().find(|c| c.name == "cacheFields").map(|f| std::mem::take(&mut f.children)).unwrap_or_default();
                match own {
                    Some(own) => drop(self.read.insert(own, fields)),
                    None => listed.push((number, fields)),
                }
            }
            for (number, fields) in listed {
                self.read.entry(number).or_insert(fields);
            }
        }
        self.read.get(&id).map(Vec::as_slice).unwrap_or_default()
    }
}

fn listed_items(cx: &mut Ctx<'_>, cache: &El, fields: &mut Fields<'_>) -> Vec<KeptSlicerItem> {
    let Some(data) = cache.child("data") else { return vec![] };
    if let Some(olap) = data.child("olap") {
        return olap_items(olap);
    }
    let Some(tabular) = data.child("tabular") else { return vec![] };
    let (Some(id), Some(name)) = (tabular.attr_u32("pivotCacheId"), cache.attr("sourceName")) else { return vec![] };
    let system = cx.date_system;
    let Some(field) = fields.of(cx, id).iter().find(|f| f.attr("name") == Some(name)) else { return vec![] };
    let grouped = field.child("fieldGroup").and_then(|g| g.child("groupItems"));
    let Some(values) = grouped.or_else(|| field.child("sharedItems")).map(|v| v.children.as_slice()) else { return vec![] };
    let crossed = tabular.attr("crossFilter").unwrap_or("showItemsWithDataAtTop");
    let mut out: Vec<KeptSlicerItem> = tabular
        .child("items")
        .into_iter()
        .flat_map(|l| l.kids("i"))
        .take(MAX_ITEMS)
        .filter_map(|i| {
            let (value, date) = value_of(values.get(i.attr_u32("x")? as usize)?, system);
            Some(KeptSlicerItem { value, date, chosen: i.flag("s", false), data: crossed == "none" || !i.flag("nd", false) })
        })
        .collect();
    if crossed == "showItemsWithDataAtTop" {
        out.sort_by_key(|i| !i.data);
    }
    out
}

/// The items of a slicer on a data model: those of the first level that has any.
fn olap_items(olap: &El) -> Vec<KeptSlicerItem> {
    let chosen: HashSet<&str> = olap.child("selections").into_iter().flat_map(|s| s.kids("selection")).filter_map(|s| s.attr("n")).collect();
    let all = chosen.is_empty() || chosen.iter().any(|n| n.ends_with(".[All]"));
    let levels = olap.child("levels").into_iter().flat_map(|l| l.kids("level"));
    let items = |level: &El| -> Vec<KeptSlicerItem> {
        let found = level.child("ranges").into_iter().flat_map(|r| r.kids("range")).flat_map(|r| r.kids("i"));
        found
            .take(MAX_ITEMS)
            .filter_map(|i| {
                let name = i.attr("n")?;
                let text = i.attr("c").unwrap_or(name);
                let chosen = all || chosen.contains(name);
                Some(KeptSlicerItem { value: Value::Text(text.into()), date: false, chosen, data: !i.flag("nd", false) })
            })
            .collect()
    };
    // The one that names all of them comes before.
    levels.filter(|l| l.attr("uniqueName").is_none_or(|n| !n.ends_with(".[(All)]"))).map(items).find(|i| !i.is_empty()).unwrap_or_default()
}

/// An item of a cache's field, and whether it is a date.
fn value_of(e: &El, system: gridcraft_core::DateSystem) -> (Value, bool) {
    let v = e.attr("v").unwrap_or_default();
    let text = || Value::Text(v.into());
    match e.name.as_str() {
        "m" => (Value::Empty, false),
        "n" => (v.trim().parse::<f64>().ok().filter(|n| n.is_finite()).map_or_else(text, Value::Number), false),
        "b" => (Value::Bool(matches!(v.trim(), "1" | "true")), false),
        "d" => {
            let serial = crate::sheet_read::parse_iso_datetime_with(v, |y, m, d| gridcraft_core::date::serial_from_iso_ymd(system, y, m, d));
            serial.map_or_else(|| (text(), false), |n| (Value::Number(n), true))
        }
        _ => (text(), false),
    }
}

// ---------------------------------------------------------------- styles

fn look(name: Option<&str>, styles: Option<&El>, cx: &Ctx<'_>) -> SlicerLook {
    let list = styles.and_then(|s| s.child("extLst")).into_iter().flat_map(|l| l.kids("ext"));
    let (mut own, mut formats) = (None, None);
    for e in list {
        own = own.or_else(|| e.child("slicerStyles"));
        formats = formats.or_else(|| e.child("dxfs"));
    }
    let name = name.or_else(|| own.and_then(|s| s.attr("defaultSlicerStyle"))).unwrap_or("SlicerStyleLight1");
    let frame = styles.and_then(|s| s.child("tableStyles")).into_iter().flat_map(|s| s.kids("tableStyle")).find(|s| s.attr("name") == Some(name));
    let items = own.into_iter().flat_map(|s| s.kids("slicerStyle")).find(|s| s.attr("name") == Some(name));
    if frame.is_none() && items.is_none() {
        return built_in(name);
    }
    let plain = SlicerFace { fill: None, line: None, ink: Color::Theme(1, 0), bold: false };
    let mut out = SlicerLook {
        whole: SlicerFace { fill: Some(Color::Theme(0, 0)), ..plain },
        header: plain,
        sizes: [11.0; 2],
        items: [plain, plain, plain, plain],
    };
    let mut size = [None; 2];
    for e in frame.into_iter().flat_map(|f| f.kids("tableStyleElement")) {
        let Some(style) = e.attr_u32("dxfId").and_then(|i| cx.dxfs.get(i as usize)) else { continue };
        let stated = (style.dxf_stated.size || style.font.size != gridcraft_model::Font::default().size).then_some(style.font.size);
        match e.attr("type") {
            Some("wholeTable") => {
                out.whole = face(style, out.whole);
                size[1] = stated;
            }
            Some("headerRow") => {
                let line = opt(style.borders.bottom.color, style.borders.bottom.style != gridcraft_model::BorderStyle::None);
                out.header = SlicerFace { line, ..face(style, plain) };
                size[0] = stated;
            }
            _ => {}
        }
    }
    let base = size[1].unwrap_or(11.0);
    out.sizes = [size[0].unwrap_or(base), base].map(|v| v.clamp(1.0, 409.0));
    let body = SlicerFace { fill: None, line: None, ..out.whole };
    out.items = [body; 4];
    for e in items.and_then(|s| s.child("slicerStyleElements")).into_iter().flat_map(|s| s.kids("slicerStyleElement")) {
        let of = match e.attr("type") {
            Some("selectedItemWithData") => 0,
            Some("selectedItemWithNoData") => 1,
            Some("unselectedItemWithData") => 2,
            Some("unselectedItemWithNoData") => 3,
            _ => continue,
        };
        let format = e.attr_u32("dxfId").and_then(|i| formats.and_then(|d| d.kids("dxf").nth(i as usize)));
        if let (Some(format), Some(item)) = (format, out.items.get_mut(of)) {
            *item = face(&crate::styles::read_x14_dxf(format, &cx.palette, &cx.num_fmts), body);
        }
    }
    out
}

fn opt(color: Color, drawn: bool) -> Option<Color> {
    drawn.then_some(if color == Color::Auto { Color::Theme(1, 0) } else { color })
}

/// What a differential format sets over `base`.
fn face(style: &Style, base: SlicerFace) -> SlicerFace {
    let line = [&style.borders.top, &style.borders.left, &style.borders.bottom, &style.borders.right]
        .into_iter()
        .find_map(|l| opt(l.color, l.style != gridcraft_model::BorderStyle::None));
    SlicerFace {
        fill: fill_of(&style.fill).or(base.fill),
        line: line.or(base.line),
        ink: if style.font.color == Color::Auto { base.ink } else { style.font.color },
        bold: (base.bold || style.font.bold) && !style.dxf_stated.bold,
    }
}

/// One colour for a fill: of one that fades, its last one, the lightest in the styles of Excel.
fn fill_of(fill: &Fill) -> Option<Color> {
    let last = fill.gradient.as_ref().and_then(|g| g.stops.iter().flatten().last()).map(|s| s.1);
    last.or((fill.pattern != gridcraft_model::PatternType::None).then_some(fill.fg)).filter(|c| *c != Color::Auto)
}

/// A style of Excel: six light ones and six dark ones, one for each accent, and two others.
fn built_in(name: &str) -> SlicerLook {
    let number =
        |kind: &str| name.strip_prefix("TimeSlicerStyle").or_else(|| name.strip_prefix("SlicerStyle"))?.strip_prefix(kind)?.parse::<u8>().ok();
    let accent = |n: u8, tint: i16| Color::Theme(3 + n.clamp(1, 6), tint);
    let face = |fill: Color, line: u32, ink: Color| SlicerFace { fill: Some(fill), line: Some(Color::Rgb(line)), ink, bold: false };
    let (black, white) = (Color::Rgb(0), Color::Rgb(0xFF_FFFF));
    let light = [face(white, 0xCC_CCCC, black), face(white, 0xE0_E0E0, GREY)];
    let (line, chosen, others) = if let Some(n) = number("Dark") {
        let chosen = [face(accent(n, 0), 0x99_9999, white), face(accent(n, 400), 0xCC_CCCC, GREY)];
        (accent(n, 0), chosen, [face(accent(n, 600), 0xCC_CCCC, black), face(accent(n, 800), 0xE0_E0E0, GREY)])
    } else if name.ends_with("Other1") {
        (Color::Theme(1, 500), [face(Color::Theme(0, -250), 0x99_9999, black), face(Color::Theme(0, -150), 0xCC_CCCC, GREY)], light)
    } else if name.ends_with("Other2") {
        let chosen = [face(Color::Rgb(0xB7_CDEB), 0x99_9999, black), face(Color::Rgb(0xDD_E9F8), 0xCC_CCCC, GREY)];
        (Color::Rgb(0x4F_81BD), chosen, [face(Color::Rgb(0xF0_F2F4), 0xCC_CCCC, black), face(Color::Rgb(0xF8_F9FA), 0xE0_E0E0, GREY)])
    } else {
        let n = number("Light").unwrap_or(1);
        (accent(n, 0), [face(accent(n, 600), 0x99_9999, black), face(accent(n, 800), 0xCC_CCCC, GREY)], light)
    };
    let whole = SlicerFace { fill: Some(Color::Theme(0, 0)), line: Some(line), ink: Color::Theme(1, 0), bold: false };
    let [a, b] = chosen;
    let [c, d] = others;
    SlicerLook { whole, header: SlicerFace { fill: None, bold: true, ..whole }, sizes: [11.0; 2], items: [a, b, c, d] }
}
