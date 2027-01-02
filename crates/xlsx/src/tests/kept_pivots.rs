//! A PivotTable GridCraft models is written back from its original parts while it is as it was
//! read. Packages are built in code.

use std::collections::BTreeMap;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{Cell, Workbook};

use super::make_zip;
use crate::package::Package;
use crate::xml::{self, El};
use crate::{read_xlsx, write_xlsx};

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CACHE: &str = "xl/pivotCache/pivotCacheDefinition1.xml";
const RECORDS: &str = r#"<r><x v="1"/><n v="3"/></r><r><x v="0"/><n v="4"/></r>"#;

fn rels(items: &[(&str, &str, &str)]) -> String {
    let items: String = items
        .iter()
        .map(|(id, kind, target)| {
            let kind = if kind.starts_with("http") { kind.to_string() } else { format!("{NS_R}/{kind}") };
            format!(r#"<Relationship Id="{id}" Type="{kind}" Target="{target}"/>"#)
        })
        .collect();
    format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#)
}

/// A workbook with a list on "Data" and two PivotTables with one cache on "Report", which hold
/// what the model doesn't: the items' own order, a row's description.
pub(super) fn parts(source: &str) -> BTreeMap<String, String> {
    let ct = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    let types = format!(
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/pivotTables/pivotTable1.xml" ContentType="{ct}.pivotTable+xml"/><Override PartName="/xl/pivotTables/pivotTable2.xml" ContentType="{ct}.pivotTable+xml"/><Override PartName="/{CACHE}" ContentType="{ct}.pivotCacheDefinition+xml"/><Override PartName="/xl/pivotCache/pivotCacheRecords1.xml" ContentType="{ct}.pivotCacheRecords+xml"/></Types>"#
    );
    let text = |r: &str, t: &str| format!(r#"<c r="{r}" t="str"><v>{t}</v></c>"#);
    let table = |name: &str, place: &str| {
        format!(
            r#"<pivotTableDefinition xmlns="{NS}" name="{name}" cacheId="7" dataCaption="Values" outline="1" rowHeaderCaption="Kind"><location ref="{place}" firstHeaderRow="1" firstDataRow="1" firstDataCol="1"/><pivotFields count="2"><pivotField axis="axisRow" showAll="0"><items count="3"><item x="1"/><item x="0"/><item t="default"/></items></pivotField><pivotField dataField="1" showAll="0"/></pivotFields><rowFields count="1"><field x="0"/></rowFields><rowItems count="3"><i><x/></i><i><x v="1"/></i><i t="grand"><x/></i></rowItems><colItems count="1"><i/></colItems><dataFields count="1"><dataField name="Sum of V" fld="1" baseField="0" baseItem="0"/></dataFields><pivotTableStyleInfo name="PivotStyleLight16" showRowHeaders="1" showColHeaders="1" showRowStripes="0"/></pivotTableDefinition>"#
        )
    };
    let sheet = |rows: &str| format!(r#"<worksheet xmlns="{NS}" xmlns:r="{NS_R}"><sheetData>{rows}</sheetData></worksheet>"#);
    let row = |n: u32, cells: String| format!(r#"<row r="{n}">{cells}</row>"#);
    let data = row(1, text("A1", "K") + &text("B1", "V"))
        + &row(2, text("A2", "b") + r#"<c r="B2"><v>3</v></c>"#)
        + &row(3, text("A3", "a") + r#"<c r="B3"><v>4</v></c>"#);
    let cache_rel = rels(&[("rId1", "pivotCacheDefinition", "../pivotCache/pivotCacheDefinition1.xml")]);
    let workbook = format!(
        r#"<workbook xmlns="{NS}" xmlns:r="{NS_R}"><sheets><sheet name="Data" sheetId="4" r:id="rId1"/><sheet name="Report" sheetId="9" r:id="rId2"/></sheets><pivotCaches><pivotCache cacheId="7" r:id="rId3"/></pivotCaches></workbook>"#
    );
    let cache = format!(
        r#"<pivotCacheDefinition xmlns="{NS}" xmlns:r="{NS_R}" r:id="rId1" refreshedBy="Ana" recordCount="2"><cacheSource type="worksheet"><worksheetSource {source}/></cacheSource><cacheFields count="2"><cacheField name="K" numFmtId="0"><sharedItems count="2"><s v="a"/><s v="b"/></sharedItems></cacheField><cacheField name="V" numFmtId="0"><sharedItems containsNumber="1"/></cacheField></cacheFields></pivotCacheDefinition>"#
    );
    [
        ("[Content_Types].xml", types),
        ("_rels/.rels", rels(&[("rId1", "officeDocument", "xl/workbook.xml")])),
        ("xl/workbook.xml", workbook),
        (
            "xl/_rels/workbook.xml.rels",
            rels(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "pivotCacheDefinition", "pivotCache/pivotCacheDefinition1.xml"),
            ]),
        ),
        ("xl/worksheets/sheet1.xml", sheet(&data)),
        ("xl/worksheets/sheet2.xml", sheet("")),
        (
            "xl/worksheets/_rels/sheet2.xml.rels",
            rels(&[("rId1", "pivotTable", "../pivotTables/pivotTable1.xml"), ("rId2", "pivotTable", "../pivotTables/pivotTable2.xml")]),
        ),
        ("xl/pivotTables/pivotTable1.xml", table("One", "B3:C6")),
        ("xl/pivotTables/pivotTable2.xml", table("Two", "F3:G6")),
        ("xl/pivotTables/_rels/pivotTable1.xml.rels", cache_rel.clone()),
        ("xl/pivotTables/_rels/pivotTable2.xml.rels", cache_rel),
        (CACHE, cache),
        ("xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels", rels(&[("rId1", "pivotCacheRecords", "pivotCacheRecords1.xml")])),
        ("xl/pivotCache/pivotCacheRecords1.xml", format!(r#"<pivotCacheRecords xmlns="{NS}" count="2">{RECORDS}</pivotCacheRecords>"#)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

pub(super) fn zipped(parts: &BTreeMap<String, String>) -> Vec<u8> {
    let list: Vec<(&str, &[u8])> = parts.iter().map(|(k, v)| (k.as_str(), v.as_bytes())).collect();
    make_zip(&list)
}

fn text(saved: &[u8], part: &str) -> Option<String> {
    Package::open(saved).unwrap().read(part).unwrap().map(|b| String::from_utf8(b).unwrap())
}

/// The tree of a part, so that only its content is compared.
fn tree(x: &str) -> El {
    xml::parse(x.as_bytes()).unwrap()
}

fn open(source: &str) -> (Workbook, BTreeMap<String, String>) {
    let parts = parts(source);
    let (wb, report) = read_xlsx(&zipped(&parts)).unwrap();
    assert_eq!(wb.sheet(1).unwrap().pivots.len(), 2, "{:?}", report.warnings);
    (wb, parts)
}

const RANGE: &str = r#"ref="A1:B3" sheet="Data""#;

#[test]
fn untouched_pivot_tables_are_saved_as_they_were() {
    // The second has a source that isn't in the workbook any more.
    for source in [RANGE, r#"name="Gone""#] {
        let (mut wb, parts) = open(source);
        // A change elsewhere doesn't matter.
        wb.sheet_mut(0).unwrap().cells.set(CellRef::new(8, 8), Cell::value(Value::number(1.0)));
        let saved = write_xlsx(&wb).unwrap();
        for name in parts.keys().filter(|n| n.starts_with("xl/pivot") && !n.contains("_rels")) {
            assert_eq!(tree(&text(&saved, name).unwrap()), tree(&parts[name]), "{source}: {name}");
        }
        let book = text(&saved, "xl/workbook.xml").unwrap();
        assert_eq!(book.matches("<pivotCache ").count(), 1, "{book}");
        assert!(book.contains(r#"cacheId="7""#), "{book}");
        assert_eq!(read_xlsx(&saved).unwrap().0.sheet(1).unwrap().pivots, wb.sheet(1).unwrap().pivots);
    }
}

#[test]
fn a_pivot_table_that_moved_and_whose_source_moved_keeps_the_rest() {
    let (mut wb, parts) = open(RANGE);
    let data = wb.sheet_mut(0).unwrap();
    data.name = "List & more".into();
    let report = wb.sheet_mut(1).unwrap();
    for pt in &mut report.pivots {
        pt.source = "'List & more'!$A$1:$B$3".into();
    }
    report.pivots[0].anchor = CellRef::new(4, 1);
    report.pivots[0].last_range = RangeRef::parse("B5:C8");
    let saved = write_xlsx(&wb).unwrap();
    let table = "xl/pivotTables/pivotTable1.xml";
    assert_eq!(tree(&text(&saved, table).unwrap()), tree(&parts[table].replace("B3:C6", "B5:C8")));
    assert_eq!(tree(&text(&saved, CACHE).unwrap()), tree(&parts[CACHE].replace(r#"sheet="Data""#, r#"sheet="List &amp; more""#)));
}

#[test]
fn a_cache_whose_source_has_other_values_is_refreshed_on_open() {
    let (mut wb, parts) = open(RANGE);
    wb.sheet_mut(0).unwrap().cells.set(CellRef::new(1, 1), Cell::value(Value::number(30.0)));
    let saved = write_xlsx(&wb).unwrap();
    let expected = parts[CACHE].replace(r#"recordCount="2""#, r#"recordCount="2" refreshOnLoad="1""#);
    assert_eq!(tree(&text(&saved, CACHE).unwrap()), tree(&expected));
}

#[test]
fn only_the_root_of_a_refreshed_cache_says_so() {
    let (_, mut parts) = open(RANGE);
    let ext = r#"<extLst><ext uri="{725AE2AE-9491-48be-B2B4-4EB974FC3084}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:pivotCacheDefinition/></ext></extLst></pivotCacheDefinition>"#;
    parts.insert(CACHE.to_string(), parts[CACHE].replace("</pivotCacheDefinition>", ext));
    let (mut wb, _) = read_xlsx(&zipped(&parts)).unwrap();
    wb.sheet_mut(0).unwrap().cells.set(CellRef::new(1, 1), Cell::value(Value::number(30.0)));
    let cache = text(&write_xlsx(&wb).unwrap(), CACHE).unwrap();
    assert!(cache.contains("<x14:pivotCacheDefinition/>") && cache.matches("refreshOnLoad").count() == 1, "{cache}");
}

#[test]
fn an_edited_pivot_table_is_saved_from_the_model_and_the_other_as_it_was() {
    let (mut wb, parts) = open(RANGE);
    wb.sheet_mut(1).unwrap().pivots[0].grand_totals_rows = false;
    let saved = write_xlsx(&wb).unwrap();
    let book = text(&saved, "xl/workbook.xml").unwrap();
    assert_eq!(book.matches("<pivotCache ").count(), 2, "{book}");
    let second = "xl/pivotTables/pivotTable2.xml";
    assert_eq!(tree(&text(&saved, second).unwrap()), tree(&parts[second]));
    let (back, _) = read_xlsx(&saved).unwrap();
    assert!(!back.sheet(1).unwrap().pivots[0].grand_totals_rows);
    // Without either of them their cache goes too.
    wb.sheet_mut(1).unwrap().pivots.clear();
    let saved = write_xlsx(&wb).unwrap();
    assert!(text(&saved, CACHE).is_none() && text(&saved, second).is_none());
}

#[test]
fn an_edited_pivot_table_keeps_what_the_model_has_not() {
    let mut parts = parts(RANGE);
    let part = "xl/pivotTables/pivotTable1.xml";
    let area = |attrs: &str, items: &str| {
        format!(
            r#"<format dxfId="1"><pivotArea {attrs} fieldPosition="0"><references count="1"><reference field="0" count="1" selected="0">{items}</reference></references></pivotArea></format>"#
        )
    };
    // Of "a", which is the second of the list, and of the button of the field.
    let formats = area(r#"dataOnly="0" labelOnly="1""#, r#"<x v="1"/>"#)
        + r#"<format dxfId="0"><pivotArea field="0" type="button" axis="axisRow" fieldPosition="0"/></format>"#;
    let x = parts.get_mut(part).unwrap();
    *x = x
        .replace("<pivotTableStyleInfo", &format!(r#"<formats count="2">{formats}</formats><pivotTableStyleInfo"#))
        .replace(r#"showRowStripes="0""#, r#"showRowStripes="1""#)
        .replace(r#"cacheId="7""#, r#"cacheId="7" showError="1" errorCaption="-""#)
        .replace(r#"dataField="1""#, r#"dataField="1" includeNewItemsInFilter="1""#);
    parts.get_mut("[Content_Types].xml").map(|x| {
        let ct = "application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml";
        *x = x.replace("</Types>", &format!(r#"<Override PartName="/xl/styles.xml" ContentType="{ct}"/></Types>"#));
    });
    parts.get_mut("xl/_rels/workbook.xml.rels").map(|x| {
        *x = x.replace("</Relationships>", &format!(r#"<Relationship Id="rId9" Type="{NS_R}/styles" Target="styles.xml"/></Relationships>"#));
    });
    parts.insert(
        "xl/styles.xml".into(),
        format!(r#"<styleSheet xmlns="{NS}"><dxfs count="2"><dxf><font><i/></font></dxf><dxf><font><b/></font></dxf></dxfs></styleSheet>"#),
    );
    let (mut wb, _) = read_xlsx(&zipped(&parts)).unwrap();
    let pivot = &mut wb.sheet_mut(1).unwrap().pivots[0];
    pivot.grand_totals_rows = false;
    pivot.rows[0].item_order = vec!["a".into(), "b".into()];
    let edited = |wb: &Workbook| {
        let saved = write_xlsx(wb).unwrap();
        let all = ["xl/pivotTables/pivotTable1.xml", "xl/pivotTables/pivotTable2.xml"].map(|p| tree(&text(&saved, p).unwrap()));
        let table = all.into_iter().find(|t| t.attr("name") == Some("One")).unwrap();
        let fonts = tree(&text(&saved, "xl/styles.xml").unwrap());
        let fonts: Vec<String> = fonts.child("dxfs").unwrap().kids("dxf").map(|d| d.child("font").unwrap().children[0].name.clone()).collect();
        let formats: Vec<(String, Option<String>)> = table
            .child("formats")
            .into_iter()
            .flat_map(|f| f.kids("format"))
            .map(|f| {
                let item = f.path(&["pivotArea", "references", "reference", "x"]).and_then(|x| x.attr("v")).map(str::to_string);
                (fonts[f.attr_u32("dxfId").unwrap() as usize].clone(), item)
            })
            .collect();
        (table, formats)
    };
    let (table, formats) = edited(&wb);
    // "a" is now the first.
    assert_eq!(formats, [("b".to_string(), Some("0".to_string())), ("i".to_string(), None)]);
    assert_eq!((table.attr("showError"), table.attr("errorCaption")), (Some("1"), Some("-")));
    assert_eq!(table.child("pivotTableStyleInfo").unwrap().attr("showRowStripes"), Some("1"));
    assert_eq!(table.child("pivotFields").unwrap().children[1].attr("includeNewItemsInFilter"), Some("1"));
    // The format of an item that is gone goes with it, and isn't of all of them.
    wb.sheet_mut(0).unwrap().set_value(CellRef::parse("A3").unwrap(), Value::text("c"));
    assert_eq!(edited(&wb).1, [("i".to_string(), None)]);
}

#[test]
fn an_edited_pivot_table_without_its_source_is_saved_as_it_was() {
    let (mut wb, parts) = open(RANGE);
    wb.sheet_mut(1).unwrap().pivots[0].grand_totals_rows = false;
    wb.sheet_mut(1).unwrap().pivots[0].source = "Gone!A1:B3".into();
    let saved = write_xlsx(&wb).unwrap();
    let part = "xl/pivotTables/pivotTable1.xml";
    assert_eq!(tree(&text(&saved, part).unwrap()), tree(&parts[part]));
}

/// The place in the report, the value field and the items of each of its value cells.
fn cells(wb: &Workbook) -> Option<Vec<(u32, u32, String, Vec<(String, Value)>)>> {
    let pt = &wb.sheet(1)?.pivots[0];
    let cells = crate::kept_report_cells(wb, 1, pt)?;
    Some(cells.into_iter().map(|c| (c.row, c.col, c.data_field, c.items.into_iter().map(|i| (i.label, i.value)).collect())).collect())
}

#[test]
fn a_report_says_its_value_cells_without_its_source() {
    let (mut wb, mut parts) = open(r#"name="Gone""#);
    let item = |t: &str| vec![(t.to_string(), Value::text(t))];
    let sum = || "Sum of V".to_string();
    let expected = vec![(1, 1, sum(), item("b")), (2, 1, sum(), item("a")), (3, 1, sum(), vec![])];
    assert_eq!(cells(&wb), Some(expected.clone()));
    // Wherever it is, but not with another size or definition.
    let pt = &mut wb.sheet_mut(1).unwrap().pivots[0];
    pt.anchor = CellRef::new(4, 1);
    pt.last_range = RangeRef::parse("B5:C8");
    assert_eq!(cells(&wb), Some(expected));
    wb.sheet_mut(1).unwrap().pivots[0].last_range = RangeRef::parse("B5:C9");
    assert_eq!(cells(&wb), None);
    let pt = &mut wb.sheet_mut(1).unwrap().pivots[0];
    pt.last_range = RangeRef::parse("B5:C8");
    pt.grand_totals_rows = false;
    assert_eq!(cells(&wb), None);

    // Months go by their number too.
    let months = r#"<fieldGroup base="0"><rangePr groupBy="months"/><groupItems count="2"><s v="&lt;1/1/2020"/><s v="Jan"/></groupItems></fieldGroup></cacheField>"#;
    let cache = parts[CACHE].replacen("</cacheField>", months, 1);
    parts.insert(CACHE.into(), cache);
    let (wb, _) = read_xlsx(&zipped(&parts)).unwrap();
    assert_eq!(cells(&wb).unwrap()[0].3, [("Jan".to_string(), Value::Number(1.0))]);
}

/// The copy has the PivotTables of the sheet, with the cache they share: also those that only
/// their parts hold, as their source is not in the workbook.
#[test]
fn a_copied_sheet_has_its_pivot_tables() {
    for source in [RANGE, r#"ref="A1:B3" sheet="Data" r:id="rId2""#] {
        let mut parts = parts(source);
        if source != RANGE {
            let path = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLinkPath";
            let link = format!(r#"<Relationship Id="rId2" Type="{path}" Target="other.xlsx" TargetMode="External"/></Relationships>"#);
            let rels = parts.get_mut("xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels").unwrap();
            *rels = rels.replace("</Relationships>", &link);
        }
        let (mut wb, _) = read_xlsx(&zipped(&parts)).unwrap();
        assert_eq!(wb.sheet(1).unwrap().pivots.len(), if source == RANGE { 2 } else { 0 });
        let mut copy = (*wb.sheets[1]).clone();
        copy.name = "Report (2)".into();
        copy.preserved = copy.preserved.and_then(|p| p.for_copy(&|_| {}, &|_| false)).map(std::sync::Arc::new);
        wb.sheets.push(std::sync::Arc::new(copy));
        let check = |saved: &[u8]| {
            let names = Package::open(saved).unwrap().names();
            let tables: Vec<&String> = names.iter().filter(|n| n.starts_with("xl/pivottables/") && n.ends_with(".xml")).collect();
            assert_eq!(tables.len(), 4, "{names:?}");
            for t in tables {
                let now = tree(&text(saved, t).unwrap());
                let was = if now.attr("name") == Some("One") { "xl/pivotTables/pivotTable1.xml" } else { "xl/pivotTables/pivotTable2.xml" };
                assert_eq!(now, tree(&parts[was]));
            }
            assert_eq!(text(saved, "xl/workbook.xml").unwrap().matches("<pivotCache ").count(), 1);
        };
        let saved = write_xlsx(&wb).unwrap();
        check(&saved);
        check(&write_xlsx(&read_xlsx(&saved).unwrap().0).unwrap());
    }
}
