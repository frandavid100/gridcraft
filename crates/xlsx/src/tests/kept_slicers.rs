//! Slicers and timelines are only shown, and a save writes them back while what they filter is
//! still there. Packages are built in code.

use std::collections::BTreeMap;
use std::sync::Arc;

use gridcraft_core::{CellRef, Value};
use gridcraft_model::{PivotFilter, Workbook};

use super::kept_pivots::{parts, zipped};
use crate::package::Package;
use crate::xml;
use crate::{read_xlsx, slicers_left_out, write_xlsx};

const X14: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const X15: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";
const XDR: &str = r#"xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

fn insert(p: &mut BTreeMap<String, String>, part: &str, before: &str, text: &str) {
    let x = p.get_mut(part).unwrap_or_else(|| panic!("{part}"));
    assert!(x.contains(before), "{part}: {x}");
    *x = x.replacen(before, &format!("{text}{before}"), 1);
}

fn relate(p: &mut BTreeMap<String, String>, part: &str, id: &str, kind: &str, target: &str) {
    let rel = format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#);
    if !p.contains_key(part) {
        p.insert(part.into(), r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#.into());
    }
    insert(p, part, "</Relationships>", &rel);
}

fn frame(id: u32, name: &str) -> String {
    let uri = "http://schemas.microsoft.com/office/drawing/2010/slicer";
    format!(
        r#"<xdr:twoCellAnchor><xdr:from><xdr:col>8</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>{id}</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>9</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>20</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"><mc:Choice Requires="a14"><xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="{id}" name="{name}"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm/><a:graphic><a:graphicData uri="{uri}"><sle:slicer xmlns:sle="{uri}" name="{name}"/></a:graphicData></a:graphic></xdr:graphicFrame></mc:Choice><mc:Fallback xmlns=""><xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="0" name=""/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr/></xdr:sp></mc:Fallback></mc:AlternateContent><xdr:clientData/></xdr:twoCellAnchor>"#
    )
}

/// The workbook of `kept_pivots` with, on "Report", a slicer of its two PivotTables ("Kind") and
/// one of the column "V" of a table on "Data" ("Amount").
fn package() -> BTreeMap<String, String> {
    let mut p = parts(r#"ref="A1:B3" sheet="Data""#);
    let ms = "http://schemas.microsoft.com/office/2007/relationships";
    let types = [
        ("slicerCaches/slicerCache1", "application/vnd.ms-excel.slicerCache+xml"),
        ("slicerCaches/slicerCache2", "application/vnd.ms-excel.slicerCache+xml"),
        ("slicers/slicer1", "application/vnd.ms-excel.slicer+xml"),
        ("slicers/slicer2", "application/vnd.ms-excel.slicer+xml"),
        ("drawings/drawing1", "application/vnd.openxmlformats-officedocument.drawing+xml"),
        ("tables/table1", "application/vnd.openxmlformats-officedocument.spreadsheetml.table+xml"),
    ];
    for (name, ty) in types {
        insert(&mut p, "[Content_Types].xml", "</Types>", &format!(r#"<Override PartName="/xl/{name}.xml" ContentType="{ty}"/>"#));
    }
    let list = |uri: &str, open: &str, item: &str, id: &str| {
        format!(r#"<ext uri="{uri}" xmlns:x14="{X14}" xmlns:x15="{X15}"><{open}><{item} r:id="{id}"/></{open}></ext>"#)
    };
    let caches = list("{BBE1A952-AA13-448e-AADC-164F8A28A991}", "x14:slicerCaches", "x14:slicerCache", "rId8")
        + &list("{46BE6895-7355-4a93-B00E-2C351335B9C9}", "x15:slicerCaches", "x14:slicerCache", "rId9");
    let names = "<definedNames><definedName name=\"Slicer_K\">#N/A</definedName></definedNames>";
    insert(&mut p, "xl/workbook.xml", "<pivotCaches>", names);
    insert(&mut p, "xl/workbook.xml", "</workbook>", &format!("<extLst>{caches}</extLst>"));
    relate(&mut p, "xl/_rels/workbook.xml.rels", "rId8", &format!("{ms}/slicerCache"), "slicerCaches/slicerCache1.xml");
    relate(&mut p, "xl/_rels/workbook.xml.rels", "rId9", &format!("{ms}/slicerCache"), "slicerCaches/slicerCache2.xml");
    let slicers = list("{A8765BA9-456A-4dab-B4F3-ACF838C121DE}", "x14:slicerList", "x14:slicer", "rId5")
        + &list("{3A4CF648-6AED-40f4-86FF-DC5316D8AED3}", "x14:slicerList", "x14:slicer", "rId6");
    insert(&mut p, "xl/worksheets/sheet2.xml", "</worksheet>", &format!(r#"<drawing r:id="rId4"/><extLst>{slicers}</extLst>"#));
    let report = "xl/worksheets/_rels/sheet2.xml.rels";
    relate(&mut p, report, "rId4", &format!("{R}/drawing"), "../drawings/drawing1.xml");
    relate(&mut p, report, "rId5", &format!("{ms}/slicer"), "../slicers/slicer1.xml");
    relate(&mut p, report, "rId6", &format!("{ms}/slicer"), "../slicers/slicer2.xml");
    insert(&mut p, "xl/worksheets/sheet1.xml", "</worksheet>", r#"<tableParts count="1"><tablePart r:id="rId1"/></tableParts>"#);
    relate(&mut p, "xl/worksheets/_rels/sheet1.xml.rels", "rId1", &format!("{R}/table"), "../tables/table1.xml");
    let ns = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let cache = |name: &str, body: &str| {
        format!(r#"<slicerCacheDefinition xmlns="{X14}" xmlns:x="{ns}" name="{name}" sourceName="K">{body}</slicerCacheDefinition>"#)
    };
    let on_pivots = r#"<pivotTables><pivotTable tabId="9" name="One"/><pivotTable tabId="9" name="Two"/></pivotTables><data><tabular pivotCacheId="7"><items count="2"><i x="1" s="1"/><i x="0"/></items></tabular></data>"#;
    let on_table = format!(
        r#"<extLst><x:ext uri="{{2F2917AC-EB37-4324-AD4E-5DD8C200BD13}}" xmlns:x15="{X15}"><x15:tableSlicerCache tableId="40" column="6"/></x:ext></extLst>"#
    );
    let slicer = |name: &str, cache: &str| format!(r#"<slicers xmlns="{X14}"><slicer name="{name}" cache="{cache}" rowHeight="1"/></slicers>"#);
    for (name, text) in [
        ("xl/slicerCaches/slicerCache1.xml", cache("Slicer_K", on_pivots)),
        ("xl/slicerCaches/slicerCache2.xml", cache("Slicer_V", &on_table)),
        ("xl/slicers/slicer1.xml", slicer("Kind", "Slicer_K")),
        ("xl/slicers/slicer2.xml", slicer("Amount", "Slicer_V")),
        ("xl/drawings/drawing1.xml", format!("<xdr:wsDr {XDR}>{}{}</xdr:wsDr>", frame(2, "Kind"), frame(3, "Amount"))),
        (
            "xl/tables/table1.xml",
            format!(
                r#"<table xmlns="{ns}" id="40" name="List" displayName="List" ref="A1:B3"><autoFilter ref="A1:B3"/><tableColumns count="2"><tableColumn id="5" name="K"/><tableColumn id="6" name="V"/></tableColumns></table>"#
            ),
        ),
    ] {
        p.insert(name.into(), text);
    }
    p
}

fn text(saved: &[u8], part: &str) -> Option<String> {
    Package::open(saved).unwrap().read(part).unwrap().map(|b| String::from_utf8(b).unwrap())
}

/// The slicers of a saved file, by name, with what their caches say they filter. Follows every
/// step a reader does: sheet, slicer part, cache name, workbook, cache part.
fn slicers(saved: &[u8]) -> Vec<(String, String)> {
    let mut pkg = Package::open(saved).unwrap();
    let mut listed = |owner: &str, item: &str| -> Vec<xml::El> {
        let x = xml::parse(&pkg.read(owner).unwrap().unwrap()).unwrap();
        let rels = pkg.rels(owner).unwrap();
        let exts: Vec<_> = x.child("extLst").into_iter().flat_map(|l| l.kids("ext")).flat_map(|e| &e.children).flat_map(|l| l.kids(item)).collect();
        let targets = exts.iter().map(|e| rels.iter().find(|r| Some(r.id.as_str()) == e.attr("id")).unwrap().target.clone());
        targets.map(|t| xml::parse(&pkg.read(&t).unwrap().unwrap()).unwrap()).collect()
    };
    let caches = listed("xl/workbook.xml", "slicerCache");
    let mut out = vec![];
    for part in listed("xl/worksheets/sheet2.xml", "slicer") {
        for s in part.kids("slicer") {
            let cache = caches.iter().find(|c| c.attr("name") == s.attr("cache")).unwrap();
            let pivots = cache.child("pivotTables").into_iter().flat_map(|p| p.kids("pivotTable")).filter_map(|p| p.attr("name"));
            let table = cache.child("extLst").and_then(|l| l.child("ext")).and_then(|e| e.child("tableSlicerCache"));
            let table = table.map(|t| format!("{}.{}", t.attr("tableId").unwrap(), t.attr("column").unwrap()));
            out.push((s.attr("name").unwrap().to_string(), pivots.map(str::to_string).chain(table).collect::<Vec<_>>().join(" ")));
        }
    }
    let drawing = text(saved, "xl/drawings/drawing1.xml").unwrap_or_default();
    assert_eq!(drawing.matches("sle:slicer ").count(), out.len(), "{drawing}");
    out
}

fn open() -> Workbook {
    let (wb, report) = read_xlsx(&zipped(&package())).unwrap();
    assert!(report.warnings.iter().any(|w| w.starts_with("2 slicer(s)")), "{:?}", report.warnings);
    assert!(!report.warnings.iter().any(|w| w.contains("dropped") || w.contains("skipped")), "{:?}", report.warnings);
    wb
}

fn check(wb: &Workbook, expected: &[(&str, &str)], left_out: &[&str]) {
    let saved = write_xlsx(wb).unwrap();
    let found = slicers(&saved);
    assert_eq!(found.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect::<Vec<_>>(), expected);
    assert_eq!(slicers_left_out(wb), left_out);
    // What was written is read, and written, the same.
    let (back, _) = read_xlsx(&saved).unwrap();
    assert_eq!(slicers(&write_xlsx(&back).unwrap()), found);
}

#[test]
fn slicers_of_pivot_tables_and_tables_are_saved() {
    let mut wb = open();
    // The table and its column get the ids of this save.
    check(&wb, &[("Kind", "One Two"), ("Amount", "1.2")], &[]);
    let saved = write_xlsx(&wb).unwrap();
    assert_eq!(xml::parse(text(&saved, "xl/slicerCaches/slicerCache1.xml").unwrap().as_bytes()).unwrap(), {
        xml::parse(package()["xl/slicerCaches/slicerCache1.xml"].as_bytes()).unwrap()
    });
    // A column that was renamed is the same column.
    wb.sheet_mut(0).unwrap().tables[0].columns[1].name = "W".into();
    check(&wb, &[("Kind", "One Two"), ("Amount", "1.2")], &[]);
}

#[test]
fn a_slicer_goes_with_what_it_filters() {
    let mut wb = open();
    // An edited PivotTable with another source gets another cache: the slicer stays with the other.
    wb.sheet_mut(1).unwrap().pivots[0].grand_totals_rows = false;
    wb.sheet_mut(1).unwrap().pivots[0].source = "Data!A1:B2".into();
    check(&wb, &[("Kind", "Two"), ("Amount", "1.2")], &[]);
    wb.sheet_mut(1).unwrap().pivots.pop();
    check(&wb, &[("Amount", "1.2")], &["Kind"]);
    wb.sheet_mut(0).unwrap().tables.clear();
    check(&wb, &[], &["Kind", "Amount"]);
}

#[test]
fn a_copied_sheet_has_no_slicers_of_the_original() {
    let mut wb = open();
    let mut copy = (**wb.sheets.last().unwrap()).clone();
    copy.name = "Copy".into();
    copy.preserved = None;
    wb.sheets.push(Arc::new(copy));
    check(&wb, &[("Kind", "One Two"), ("Amount", "1.2")], &[]);
}

/// The PivotTable `name` of a saved file, and the slicer cache of "Kind".
fn saved_table(saved: &[u8], name: &str) -> (xml::El, xml::El) {
    let one = |i: u32| xml::parse(text(saved, &format!("xl/pivotTables/pivotTable{i}.xml"))?.as_bytes()).ok();
    let table = (1..9).filter_map(one).find(|t| t.attr("name") == Some(name)).unwrap();
    (table, xml::parse(text(saved, "xl/slicerCaches/slicerCache1.xml").unwrap().as_bytes()).unwrap())
}

fn items<'a>(e: &'a xml::El, path: &[&str], item: &'a str) -> Vec<&'a xml::El> {
    e.path(path).into_iter().flat_map(|l| l.kids(item)).collect()
}

#[test]
fn an_edited_pivot_table_stays_with_its_slicer() {
    let mut wb = open();
    wb.sheet_mut(1).unwrap().pivots[0].grand_totals_rows = false;
    // The formats of the file's definition don't bring it back.
    for k in &mut std::sync::Arc::make_mut(wb.sheet_mut(1).unwrap().preserved.as_mut().unwrap()).pivots {
        k.part.num_fmts = vec![(200, "0.0".into())];
    }
    check(&wb, &[("Kind", "One Two"), ("Amount", "1.2")], &[]);
    let saved = write_xlsx(&wb).unwrap();
    let (table, slicer) = saved_table(&saved, "One");
    // On the cache of the file, which is made again on open, with the items where that has them.
    assert_eq!((table.attr("cacheId"), table.attr("colGrandTotals")), (Some("7"), Some("0")));
    let workbook = text(&saved, "xl/workbook.xml").unwrap();
    assert_eq!(workbook.matches("<pivotCache ").count(), 1, "{workbook}");
    let pkg = Package::open(&saved).unwrap();
    let caches: Vec<String> = pkg.names().into_iter().filter(|n| n.contains("pivotcachedefinition") && !n.contains("_rels")).collect();
    assert_eq!(caches.len(), 1);
    assert!(text(&saved, &caches[0]).unwrap().contains(r#"refreshOnLoad="1""#));
    let was = xml::parse(package()["xl/pivotTables/pivotTable1.xml"].as_bytes()).unwrap();
    let places = |t: &xml::El| items(t, &["pivotFields", "pivotField", "items"], "item").iter().map(|i| i.attr_u32("x")).collect::<Vec<_>>();
    assert_eq!(places(&table), places(&was));
    let chosen = |s: &xml::El| items(s, &["data", "tabular", "items"], "i").iter().map(|i| (i.attr_u32("x"), i.flag("s", false))).collect::<Vec<_>>();
    assert_eq!(chosen(&slicer), [(Some(1), true), (Some(0), false)]);

    // A value that the cache doesn't have: it needs one of its own.
    let mut with_new = wb.clone();
    with_new.sheet_mut(0).unwrap().set_value(CellRef::parse("A3").unwrap(), Value::text("new"));
    check(&with_new, &[("Kind", "Two"), ("Amount", "1.2")], &[]);

    // A filter of what the slicer chooses: the slicer follows it once all its PivotTables have it.
    let filter = PivotFilter { source_col: "K".into(), selected: Some(vec!["a".into()]), ..PivotFilter::default() };
    wb.sheet_mut(1).unwrap().pivots[0].filters = vec![filter.clone()];
    check(&wb, &[("Kind", "Two"), ("Amount", "1.2")], &[]);
    wb.sheet_mut(1).unwrap().pivots[1].filters = vec![filter];
    check(&wb, &[("Kind", "One Two"), ("Amount", "1.2")], &[]);
    let (table, slicer) = saved_table(&write_xlsx(&wb).unwrap(), "Two");
    let hidden: Vec<_> =
        items(&table, &["pivotFields", "pivotField", "items"], "item").iter().filter(|i| i.flag("h", false)).map(|i| i.attr_u32("x")).collect();
    let out: Vec<_> = chosen(&slicer).into_iter().filter(|(_, s)| !s).map(|(x, _)| x).collect();
    assert_eq!((hidden.len(), &hidden), (1, &out));
}

#[test]
fn what_slicers_show_is_read() {
    use gridcraft_model::{Color, KeptSlicerItems};
    let wb = open();
    let sheet = wb.sheet(1).unwrap();
    let [kind, amount] = [0, 1].map(|i| sheet.kept_objects[i].slicer.as_deref().unwrap());
    assert_eq!((kind.caption.as_deref(), kind.columns), (Some("Kind"), 1));
    let KeptSlicerItems::Listed(items) = &kind.items else { panic!("{:?}", kind.items) };
    assert_eq!(
        items.iter().map(|i| (i.value.clone(), i.chosen, i.data)).collect::<Vec<_>>(),
        [(Value::Text("b".into()), true, true), (Value::Text("a".into()), false, true)]
    );
    assert!(matches!(amount.items, KeptSlicerItems::Column { descending: false, .. }));
    // Without a style of its own, the first light one.
    assert_eq!(kind.look.items[0].fill, Some(Color::Theme(4, 600)));
}

#[test]
fn slicers_have_the_colors_of_their_style() {
    use gridcraft_model::Color;
    let mut p = package();
    let style = r#"<cellXfs count="1"><xf/></cellXfs><dxfs count="1"><dxf><font><b/><sz val="14"/></font><border><bottom style="thin"><color rgb="FF98002E"/></bottom></border></dxf></dxfs><tableStyles count="1"><tableStyle name="Mine" pivot="0" table="0" count="1"><tableStyleElement type="headerRow" dxfId="0"/></tableStyle></tableStyles>"#;
    let formats = r#"<x14:dxfs count="1"><dxf><font><color rgb="FFFFFFFF"/></font><fill><patternFill patternType="solid"><bgColor rgb="FF00AE9E"/></patternFill></fill></dxf></x14:dxfs>"#;
    let items = r#"<x14:slicerStyles defaultSlicerStyle="Mine"><x14:slicerStyle name="Mine"><x14:slicerStyleElements><x14:slicerStyleElement type="selectedItemWithData" dxfId="0"/></x14:slicerStyleElements></x14:slicerStyle></x14:slicerStyles>"#;
    let sheet = format!(
        r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">{style}<extLst><ext uri="{{46F421CA-312F-682f-3DD2-61675219B42D}}" xmlns:x14="{X14}">{formats}</ext><ext uri="{{EB79DEF2-80B8-43e5-95BD-54CBDDF9020C}}" xmlns:x14="{X14}">{items}</ext></extLst></styleSheet>"#
    );
    if p.insert("xl/styles.xml".into(), sheet).is_none() {
        insert(
            &mut p,
            "[Content_Types].xml",
            "</Types>",
            r#"<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>"#,
        );
        relate(&mut p, "xl/_rels/workbook.xml.rels", "rId90", &format!("{R}/styles"), "styles.xml");
    }
    let wb = read_xlsx(&zipped(&p)).unwrap().0;
    let look = &wb.sheet(1).unwrap().kept_objects[0].slicer.as_deref().unwrap().look;
    assert_eq!((look.header.bold, look.header.line, look.sizes), (true, Some(Color::Rgb(0x98_002E)), [14.0, 11.0]));
    assert_eq!((look.items[0].fill, look.items[0].ink), (Some(Color::Rgb(0x00_AE9E)), Color::Rgb(0xFF_FFFF)));
    assert_eq!(look.items[2].fill, None);
}
