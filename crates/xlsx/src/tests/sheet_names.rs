//! Sheet names XLSX cannot hold are refused on export instead of breaking formulas on reopen.

use std::sync::Arc;

use gridcraft_model::{Sheet, Workbook};

use crate::{IoError, write_xlsx};

fn book(names: &[&str]) -> Workbook {
    let mut wb = Workbook::new();
    wb.sheets = names.iter().map(|n| Arc::new(Sheet::new(*n))).collect();
    wb
}

#[test]
fn unrepresentable_sheet_names_are_refused() {
    let long_a = format!("{}X", "A".repeat(31));
    let long_b = format!("{}Y", "A".repeat(31));
    for names in [vec!["Data", "a/b"], vec![long_a.as_str(), long_b.as_str()], vec!["Data", "data"], vec!["Data", ""]] {
        assert!(matches!(write_xlsx(&book(&names)), Err(IoError::Format(_))), "{names:?}");
    }
    assert!(write_xlsx(&book(&["Data", "Other"])).is_ok());
}

/// A saved sheet keeps its `sheetId`; a copied or new sheet gets one no other sheet asks for.
#[test]
fn sheet_ids_survive_a_save() {
    let mut wb = book(&["A", "B", "C", "D"]);
    for (sheet, id) in wb.sheets.iter_mut().zip([3, 7, 0, 3]) {
        Arc::make_mut(sheet).file_id = id;
    }
    let (read, _) = crate::read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    let ids: Vec<u32> = read.sheets.iter().map(|s| s.file_id).collect();
    assert_eq!(ids, [3, 7, 1, 2]);
    let (again, _) = crate::read_xlsx(&write_xlsx(&read).unwrap()).unwrap();
    assert_eq!(again.sheets.iter().map(|s| s.file_id).collect::<Vec<_>>(), ids);
}

/// Repairing repeated names takes one set lookup per candidate, so thousands of sheets sharing
/// a name are renamed without rescanning the workbook for every suffix tried.
#[test]
fn repeated_sheet_names_are_repaired_without_rescans() {
    let mut names = crate::read::SheetNames::default();
    assert_eq!(names.unique("Data", 0), "Data");
    assert_eq!(names.unique("data", 1), "data (2)");
    assert_eq!(names.unique("", 2), "Sheet3");
    assert_eq!(names.unique("Data (3)", 3), "Data (3)");
    for i in 4..100_000 {
        assert_eq!(names.unique("Data", i), format!("Data ({i})"));
    }
}

/// A comma in a sheet's name is not one between areas.
#[test]
fn print_ranges_of_a_sheet_with_a_comma_in_its_name() {
    use crate::read::{parse_print_area, parse_print_titles};
    let area = |s: &str| gridcraft_core::RangeRef::parse(s);
    assert_eq!(parse_print_area("'Sales, ''West'''!$A$1:$C$10"), area("A1:C10"));
    assert_eq!(parse_print_area("'Sales, West'!$B$2,'Sales, West'!$D$4"), area("B2"));
    assert_eq!(parse_print_titles("'Sales, West'!$A:$B,'Sales, West'!$1:$2"), (Some((0, 1)), Some((0, 1))));
}

/// A print area of several ranges, or of a table, is saved as it was; one set since replaces it.
#[test]
fn a_print_area_that_is_not_one_range_is_kept() {
    use gridcraft_core::RangeRef;
    let mut wb = book(&["Data", "Table", "Gone"]);
    let mut keep = |i: usize, text: &str| {
        Arc::make_mut(&mut wb.sheets[i]).print.print_area = crate::read::parse_print_area(text);
        wb.names_mut().extend(crate::read::print_area_name(i, text));
    };
    keep(0, "Data!$A$1:$B$5,Data!#REF!,Data!$D$1:$E$5");
    keep(1, "Table1[[#All],[One]:[Two]]");
    keep(2, "Gone!$A$1:$B$2,Gone!#REF!");
    let saved = |wb: &Workbook| {
        let bytes = write_xlsx(wb).unwrap();
        let mut pkg = crate::package::Package::open(&bytes).unwrap();
        let text = String::from_utf8(pkg.read("xl/workbook.xml").unwrap().unwrap().to_vec()).unwrap();
        let areas: Vec<String> = text.split("_xlnm.Print_Area\"").skip(1).map(|t| t[..t.find("</").unwrap()].trim().to_string()).collect();
        (areas, crate::read_xlsx(&bytes).unwrap().0)
    };
    let (mut areas, mut read) = saved(&wb);
    areas.sort();
    let want =
        ["localSheetId=\"0\">Data!$A$1:$B$5,Data!$D$1:$E$5", "localSheetId=\"1\">Table1[[#All],[One]:[Two]]", "localSheetId=\"2\">Gone!$A$1:$B$2"];
    assert_eq!(areas, want);
    assert_eq!(read.sheets[0].print.print_area, RangeRef::parse("A1:B5"));
    Arc::make_mut(&mut read.sheets[0]).print.print_area = RangeRef::parse("A1:C9");
    read.drop_print_area_name(1);
    let (mut areas, _) = saved(&read);
    areas.sort();
    assert_eq!(areas, ["localSheetId=\"0\">Data!$A$1:$C$9", want[2]]);
}
