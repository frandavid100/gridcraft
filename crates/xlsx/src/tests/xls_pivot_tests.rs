//! PivotTables of an `.xls`, from their records to the parts an `.xlsx` keeps.

use super::xls_tests::{cat, rec, u16s};
use crate::{LeftOut, read_xls, read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{PivotFunc, PivotLayout};

const NONE: u16 = 0xFFFF;

/// A string with its flags, and its length in front when `counted`.
fn text(s: &str, counted: bool) -> Vec<u8> {
    let length = if counted { u16s(&[s.len() as u16]) } else { vec![] };
    cat(&[&length, &[0], s.as_bytes()])
}

fn item(s: &str) -> Vec<u8> {
    rec(0x00CD, &text(s, true))
}

fn number(n: f64) -> Vec<u8> {
    rec(0x00C9, &n.to_le_bytes())
}

/// A field of a cache: its flags, how many items it has, and its name.
fn cache_field(flags: u16, items: u16, name: &str) -> Vec<u8> {
    rec(0x00C7, &cat(&[&u16s(&[flags, 0, 0, items, 0, 0, items]), &text(name, true)]))
}

/// The cache of a list with regions, years and sales, and `calculated` fields after those.
fn cache(calculated: &[Vec<u8>], fields: u16) -> Vec<u8> {
    let row = |region: u8, year: u8, sales: f64| cat(&[&rec(0x00C8, &[region, year]), &number(sales)]);
    cat(&[
        &rec(0x00C6, &cat(&[&4u32.to_le_bytes(), &u16s(&[1, 0x21, 0, 3, fields, 4, 1, 3]), &text("Ana", false)])),
        &rec(0x0122, &cat(&[&40000.5f64.to_le_bytes(), &[0; 4]])),
        &cache_field(0x0481, 3, "Region"),
        &item("North"),
        &item("South"),
        &item("West"),
        &cache_field(0x0561, 2, "Year"),
        &number(2001.0),
        &number(2002.0),
        &cache_field(0x0562, 0, "Sales"),
        &calculated.concat(),
        &row(0, 0, 1.0),
        &row(1, 0, 2.5),
        &row(0, 1, 4.0),
        &row(2, 1, 8.0),
        &rec(0x000A, &[]),
    ])
}

/// A calculated field: `Sales/2`.
fn half() -> Vec<u8> {
    let tokens = [0x18, 0x1D, 0, 0, 0, 0, 0x1E, 2, 0, 0x06];
    cat(&[&cache_field(0x8000, 0, "Half"), &rec(0x00F9, &cat(&[&u16s(&[tokens.len() as u16, 1]), &tokens])), &rec(0x00F6, &u16s(&[0, 2, NONE, 0]))])
}

/// The PivotTable at D3:E6: a row for each region but West, which is hidden, the year 2001, and
/// the values of `fields` fields, the last of them shown.
fn table(fields: u16) -> Vec<u8> {
    let field = |axis: u16, items: &[(u16, u16, u16)], flags: u32| {
        cat(&[
            &rec(0x00B1, &u16s(&[axis, 1, 1, items.len() as u16, NONE])),
            &items.iter().flat_map(|(kind, flags, item)| rec(0x00B2, &u16s(&[*kind, *flags, *item, NONE]))).collect::<Vec<u8>>(),
            &rec(0x0100, &cat(&[&flags.to_le_bytes(), &u16s(&[NONE, NONE, 0, NONE]), &[0; 8]])),
        ])
    };
    let line = |kind: u16, item: u16| u16s(&[0, kind, 1, 0, item]);
    let calculated = if fields > 3 { field(8, &[], 0x203E) } else { vec![] };
    cat(&[
        &rec(
            0x00B0,
            &cat(&[&u16s(&[2, 5, 3, 4, 2, 3, 4, 0, 0, 1, NONE, fields, 1, 0, 1, 1, 3, 1, 0x020B, 1, 1, 4]), &text("P", false), &text("Data", false)]),
        ),
        // Newest first.
        &field(1, &[(0, 0, 1), (0, 0, 0), (0, 1, 2), (1, 0, 0)], 0x0000_001E),
        &field(4, &[(0, 0, 0), (0, 0, 1), (1, 0, 0)], 0x0000_001E),
        &field(if fields > 3 { 0 } else { 8 }, &[], 0x0000_001E),
        &calculated,
        &rec(0x00B4, &u16s(&[0])),
        &rec(0x00B6, &u16s(&[1, 0, 1])),
        &rec(0x00C5, &cat(&[&u16s(&[fields - 1, 0, 0, 0, 0, 4, 5]), &text("Total", false)])),
        &rec(0x00B5, &cat(&[&line(0, 0), &line(0, 1), &line(0xD, 0)])),
        &rec(0x00B5, &u16s(&[0, 0, 1, 0])),
        &rec(0x00F1, &cat(&[&u16s(&[0, NONE, NONE, NONE, 0, 1, 1]), &0x004F_0200u32.to_le_bytes(), &u16s(&[NONE; 3])])),
    ])
}

/// The records of the globals for a range of a sheet of this workbook or another.
fn range(place: &str) -> Vec<u8> {
    cat(&[&rec(0x00D5, &u16s(&[1])), &rec(0x00E3, &u16s(&[1])), &rec(0x0051, &cat(&[&u16s(&[0, 4]), &[0, 2], &text(place, true)]))])
}

fn book(source: &[u8], cache: &[u8], table: &[u8]) -> Vec<u8> {
    let bof = |kind: u16| rec(0x0809, &cat(&[&u16s(&[0x0600, kind, 0x0DBB, 0x07CC]), &[0; 8]]));
    let label = |row: u16, col: u16, s: &str| rec(0x0204, &cat(&[&u16s(&[row, col, 0]), &text(s, true)]));
    let value = |row: u16, col: u16, n: f64| rec(0x0203, &cat(&[&u16s(&[row, col, 0]), &n.to_le_bytes()]));
    let list = [("North", 2001.0, 1.0), ("South", 2001.0, 2.5), ("North", 2002.0, 4.0), ("West", 2002.0, 8.0)];
    let mut cells = cat(&[&label(0, 0, "Region"), &label(0, 1, "Year"), &label(0, 2, "Sales")]);
    for (i, (region, year, sales)) in list.into_iter().enumerate() {
        let row = i as u16 + 1;
        cells.extend(cat(&[&label(row, 0, region), &value(row, 1, year), &value(row, 2, sales)]));
    }
    let eof = rec(0x000A, &[]);
    let globals = |at: u32| {
        let sheet = rec(0x0085, &cat(&[&at.to_le_bytes(), &[0, 0, 1, 0], b"S"]));
        cat(&[&bof(0x0005), &rec(0x00E0, &[0; 20]), source, &sheet, &eof])
    };
    let at = globals(0).len() as u32;
    let stream = cat(&[&globals(at), &bof(0x0010), &cells, table, &eof]);
    craft_cfb::write_streams(craft_cfb::Version::V3, &[("Workbook", &stream), ("_SX_DB_CUR/0001", cache)]).unwrap()
}

fn part(file: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(file)).unwrap();
    let mut out = String::new();
    std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut out).unwrap();
    out
}

#[test]
fn a_pivot_table_of_this_workbook_is_read_and_saved_as_it_was() {
    let (wb, report) = read_xls(&book(&range("\u{2}S"), &cache(&[], 3), &table(3))).unwrap();
    assert_eq!(report.left_out.get(&LeftOut::PivotTables), None);
    let p = &wb.sheets[0].pivots[0];
    assert_eq!((p.name.as_str(), p.source.as_str(), p.layout), ("P", "S!$A$1:$C$5", PivotLayout::Tabular));
    assert_eq!((p.anchor, p.last_range), (CellRef::new(2, 3), RangeRef::parse("D1:E6")));
    assert_eq!((p.rows[0].source_col.as_str(), &p.rows[0].item_order[..]), ("Region", &["South", "North", "West"].map(String::from)[..]));
    let filters: Vec<_> = p.filters.iter().map(|f| (f.source_col.as_str(), f.selected.clone().unwrap())).collect();
    assert_eq!(filters, [("Year", vec!["2001".to_string()]), ("Region", vec!["South".to_string(), "North".to_string()])]);
    assert_eq!((p.values[0].name.as_str(), p.values[0].func, p.values[0].number_format.as_deref()), ("Total", PivotFunc::Sum, Some("#,##0.00")));
    assert_eq!(p.not_modelled, None);

    let saved = write_xlsx(&wb).unwrap();
    let (again, _) = read_xlsx(&saved).unwrap();
    assert_eq!(again.sheets[0].pivots, wb.sheets[0].pivots);
    let rows = part(&saved, "xl/pivotCache/pivotCacheRecords1.xml");
    assert!(rows.contains(r#"count="4"><r><x v="0"/><x v="0"/><n v="1"/></r>"#), "{rows}");
    let table = part(&saved, "xl/pivotTables/pivotTable1.xml");
    assert!(table.contains(r#"<rowItems count="3"><i><x/></i><i><x v="1"/></i><i t="grand"><x/></i></rowItems>"#), "{table}");
    let cache = part(&saved, "xl/pivotCache/pivotCacheDefinition1.xml");
    assert!(cache.contains(r#"<worksheetSource ref="A1:C5" sheet="S"/>"#) && !cache.contains("refreshOnLoad"), "{cache}");
}

#[test]
fn a_calculated_field_of_an_xls_keeps_its_formula() {
    let (wb, report) = read_xls(&book(&range("\u{2}S"), &cache(&[half()], 4), &table(4))).unwrap();
    assert_eq!(report.left_out.get(&LeftOut::PivotTables), None);
    let p = &wb.sheets[0].pivots[0];
    assert_eq!((p.calculated_fields[0].name.as_str(), p.calculated_fields[0].formula.as_str()), ("Half", "=Sales/2"));
    assert_eq!(p.values[0].source_col, "Half");
}

#[test]
fn a_pivot_table_of_another_workbook_or_a_query_is_kept_for_saving() {
    let other = range("\u{1}\u{1}CMy files\u{3}[Sales #1.xls]List");
    let (wb, report) = read_xls(&book(&other, &cache(&[], 3), &table(3))).unwrap();
    assert!(wb.sheets[0].pivots.is_empty() && !report.left_out.contains_key(&LeftOut::PivotTables));
    let saved = write_xlsx(&wb).unwrap();
    let rels = part(&saved, "xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels");
    assert!(rels.contains(r"file:///C:\My%20files\Sales%20%231.xls"), "{rels}");
    assert!(part(&saved, "xl/pivotCache/pivotCacheDefinition1.xml").contains(r#"ref="A1:C5" sheet="List""#));

    let string = |s: &str| rec(0x00CD, &text(s, true));
    let query = cat(&[
        &rec(0x00D5, &u16s(&[1])),
        &rec(0x00E3, &u16s(&[2])),
        &rec(0x00DC, &u16s(&[0x19, 0, 1, 0, 0, 2])),
        &string("SELECT * FROM sales"),
        &string("DSN=Shop;"),
        &string("UID=ana;"),
    ]);
    let (wb, report) = read_xls(&book(&query, &cache(&[], 3), &table(3))).unwrap();
    assert!(!report.left_out.contains_key(&LeftOut::PivotTables));
    let saved = write_xlsx(&wb).unwrap();
    let connections = part(&saved, "xl/connections.xml");
    assert!(connections.contains(r#"<dbPr connection="DSN=Shop;UID=ana;" command="SELECT * FROM sales"/>"#), "{connections}");
    assert!(part(&saved, "xl/pivotTables/pivotTable1.xml").contains(r#"name="P""#));
}

#[test]
fn what_is_not_read_of_a_pivot_table_of_an_xls_is_counted() {
    let left = |cache: &[u8], table: &[u8]| {
        let (wb, report) = read_xls(&book(&range("\u{2}S"), cache, table)).unwrap();
        assert!(wb.sheets[0].pivots.is_empty());
        report.left_out.get(&LeftOut::PivotTables).copied()
    };
    // Years in groups.
    let groups = cat(&[
        &cache(&[], 3)[..0],
        &rec(0x00C6, &cat(&[&0u32.to_le_bytes(), &u16s(&[1, 0x21, 0, 1, 1, 0, 1, NONE])])),
        &cache_field(0x0501, 1, "Year"),
        &rec(0x00D8, &[0; 2]),
    ]);
    assert_eq!(left(&groups, &table(1)), Some(1));
    // A cache cut short, none at all, and one with fewer fields than the table.
    let whole = cache(&[], 3);
    assert_eq!(left(&whole[..whole.len() / 2], &table(3)), Some(1));
    assert_eq!(left(&[], &table(3)), Some(1));
    assert_eq!(left(&whole, &table(4)), Some(1));
    // A table cut short after its first record.
    assert_eq!(left(&whole, &rec(0x00B0, &[0; 12])), Some(1));
}
