use serde_json::{Value as Json, json};

use super::*;
use crate::Session;

fn run(s: &mut Session, cmd: &str, p: Json) -> Json {
    s.execute(cmd, p).unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

/// A workbook with a "Budget" sheet.
fn book() -> Session {
    let mut s = Session::new();
    s.new_workbook();
    run(&mut s, "sheet.rename", json!({"name": "Budget"}));
    let rows = json!([["Item", "Cost"], ["Rent", 120], ["Food", 80], ["Total", "=SUM(B2:B3)"], ["Double", "=B4*2"]]);
    run(&mut s, "range.setValues", json!({"range": "A1:B5", "values": rows}));
    s
}

fn file_of(s: &Session) -> String {
    crate::io::base64_encode(&crate::io::save_bytes(&s.doc().unwrap().wb, "old.xlsx").unwrap())
}

fn compare(s: &mut Session, data: &str) -> Json {
    run(s, "review.compare", json!({"name": "old.xlsx", "data": data}))
}

#[test]
fn an_unchanged_copy_has_no_differences() {
    let mut s = book();
    run(&mut s, "cell.set", json!({"cell": "D1", "input": "=SEQUENCE(3,2)"}));
    let data = file_of(&s);
    let r = compare(&mut s, &data);
    assert_eq!((&r["name"], &r["byPosition"], &r["truncated"]), (&json!("old.xlsx"), &json!(false), &json!(false)));
    assert_eq!(r["changes"], json!([]), "spilled values are their formula's");
}

#[test]
fn cells_are_listed_with_both_sides_and_formulas_not_by_their_results() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "cell.set", json!({"cell": "B2", "input": "135"}));
    run(&mut s, "cell.set", json!({"cell": "B5", "input": "=B4*3"}));
    run(&mut s, "cell.set", json!({"cell": "A3", "input": ""}));
    run(&mut s, "range.setValues", json!({"range": "D2:E3", "values": [[1, 2], [3, 4]]}));
    let changes = compare(&mut s, &data)["changes"].clone();

    assert_eq!(
        changes,
        json!([
            {"kind": "changed", "what": "cells", "sheet": 0, "name": "Budget", "range": "B2",
                "before": {"text": "120", "formula": null}, "now": {"text": "135", "formula": null}},
            {"kind": "deleted", "what": "cells", "sheet": 0, "name": "Budget", "range": "D2:E3", "onlyIn": "book",
                "now": {"text": "1", "formula": null}},
            {"kind": "inserted", "what": "cells", "sheet": 0, "name": "Budget", "range": "A3", "onlyIn": "file",
                "before": {"text": "Food", "formula": null}},
            {"kind": "changed", "what": "cells", "sheet": 0, "name": "Budget", "range": "B5",
                "before": {"text": "400", "formula": "=B4*2"}, "now": {"text": "645", "formula": "=B4*3"}},
        ]),
        "B4 is still the same sum"
    );
    // The list follows the workbook, and nothing of the comparison is an undo step.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(run(&mut s, "review.revisions", json!({}))["changes"].as_array().unwrap().len(), 3);
    run(&mut s, "review.endCompare", json!({}));
    assert!(s.execute("review.revisions", json!({})).is_err());
}

#[test]
fn sheets_match_by_name_wherever_they_are() {
    let mut s = book();
    for name in ["Old", "Last"] {
        run(&mut s, "home.insertSheet", json!({"name": name}));
        run(&mut s, "cell.set", json!({"cell": "A1", "input": name}));
    }
    let data = file_of(&s);
    let place = |s: &Session, name: &str| s.doc().unwrap().wb.sheet_index(name).unwrap();
    let old = place(&s, "Old");
    run(&mut s, "sheet.rename", json!({"sheet": old, "name": "New"}));
    let from = place(&s, "Last");
    run(&mut s, "sheet.move", json!({"sheet": from, "to": 0}));
    let changes = compare(&mut s, &data)["changes"].clone();
    let list: Vec<_> = changes
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["kind"].as_str().unwrap(), c["what"].as_str().unwrap(), c["name"].as_str().unwrap(), c["onlyIn"].as_str()))
        .collect();
    assert_eq!(list.len(), 2, "{changes}");
    assert!(list.contains(&("inserted", "sheet", "Old", Some("file"))) && list.contains(&("deleted", "sheet", "New", Some("book"))));
}

#[test]
fn a_long_list_is_cut_and_says_so() {
    let mut s = book();
    let data = file_of(&s);
    let rows: Vec<Json> = (0..MAX_CHANGES as u32 + 5).map(|i| if i % 2 == 0 { json!([i, null]) } else { json!([null, i]) }).collect();
    run(&mut s, "range.setValues", json!({"range": format!("D1:E{}", rows.len()), "values": rows}));
    let r = compare(&mut s, &data);
    assert_eq!((r["changes"].as_array().unwrap().len(), &r["truncated"]), (MAX_CHANGES, &json!(true)));
    assert!(s.execute("review.compare", json!({})).is_err());
}

fn shown(s: &Session, sheet: &str, cell: &str) -> String {
    let wb = &s.doc().unwrap().wb;
    crate::display::cell_text(wb, wb.sheet(wb.sheet_index(sheet).unwrap()).unwrap(), CellRef::parse(cell).unwrap())
}

fn left(s: &mut Session) -> usize {
    run(s, "review.revisions", json!({}))["changes"].as_array().unwrap().len()
}

#[test]
fn accepting_takes_the_files_cells_in_one_undo_step() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "home.numberFormat", json!({"range": "B2", "code": "0.00"}));
    run(&mut s, "range.setValues", json!({"range": "B2:B3", "values": [[1], [2]]}));
    run(&mut s, "cell.set", json!({"cell": "B5", "input": "gone"}));
    run(&mut s, "cell.set", json!({"cell": "D9", "input": "new"}));
    compare(&mut s, &data);
    assert_eq!(left(&mut s), 3);
    assert_eq!(run(&mut s, "review.accept", json!({"index": 0})), json!({"left": 2}));
    // The cell's format stays, and what depends on it is worked out again.
    assert_eq!((shown(&s, "Budget", "B2"), shown(&s, "Budget", "B4")), ("120.00".into(), "200".into()));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((shown(&s, "Budget", "B2"), left(&mut s)), ("1.00".into(), 3));
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "B5"), shown(&s, "Budget", "D9")), ("400".into(), String::new()));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((shown(&s, "Budget", "B5"), left(&mut s)), ("gone".into(), 3));
    assert!(s.execute("review.accept", json!({"index": 9})).is_err() && s.execute("review.accept", json!({})).is_err());
}

#[test]
fn rejecting_drops_a_difference_and_leaves_the_workbook() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "range.setValues", json!({"range": "B2:C2", "values": [[1, 2]]}));
    run(&mut s, "home.insertSheet", json!({"name": "New"}));
    compare(&mut s, &data);
    assert_eq!(run(&mut s, "review.reject", json!({"index": 0})), json!({"left": 2}));
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!(shown(&s, "Budget", "B2"), "1", "rejected, so not taken");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(run(&mut s, "review.reject", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "C2"), s.doc().unwrap().wb.sheets.len()), ("2".into(), 2));
}

#[test]
fn a_deleted_sheet_comes_back_with_its_formats_names_and_tables() {
    let mut s = book();
    run(&mut s, "home.insertSheet", json!({"name": "Rates"}));
    run(&mut s, "range.setValues", json!({"range": "A1:B2", "values": [["Kind", "Rate"], ["low", 0.5]]}));
    run(&mut s, "home.numberFormat", json!({"range": "B2", "code": "0%"}));
    run(&mut s, "insert.table", json!({"range": "A1:B2", "header": true, "name": "RateTable"}));
    run(&mut s, "formulas.defineName", json!({"name": "BaseRate", "refersTo": "=Rates!$B$2"}));
    run(&mut s, "cell.set", json!({"cell": "D1", "input": "=BaseRate*2"}));
    run(&mut s, "cell.set", json!({"cell": "D2", "input": "=SUM(RateTable[Rate])"}));
    run(&mut s, "sheet.activate", json!({"sheet": "Budget"}));
    run(&mut s, "cell.set", json!({"cell": "C1", "input": "=Rates!B2*10"}));
    let data = file_of(&s);
    let place = |s: &Session, name: &str| s.doc().unwrap().wb.sheet_index(name);
    let at = place(&s, "Rates").unwrap();
    run(&mut s, "home.deleteSheet", json!({"sheet": at}));
    run(&mut s, "formulas.deleteName", json!({"name": "BaseRate"}));
    assert_eq!(shown(&s, "Budget", "C1"), "#REF!");
    compare(&mut s, &data);
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!(place(&s, "Rates"), Some(at));
    assert_eq!(shown(&s, "Rates", "B2"), "50%");
    assert_eq!((shown(&s, "Rates", "D1"), shown(&s, "Rates", "D2"), shown(&s, "Budget", "C1")), ("1".into(), "0.5".into(), "5".into()));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(place(&s, "Rates"), None);
}

#[test]
fn arrays_come_and_go_whole() {
    let mut s = book();
    run(&mut s, "cell.set", json!({"cell": "D1", "input": "=SEQUENCE(3)"}));
    let with = file_of(&s);
    run(&mut s, "cell.set", json!({"cell": "D1", "input": ""}));
    run(&mut s, "range.setValues", json!({"range": "D1:D3", "values": [[7], [8], [9]]}));
    let without = file_of(&s);
    compare(&mut s, &with);
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "D1"), shown(&s, "Budget", "D3")), ("1".into(), "3".into()));
    compare(&mut s, &without);
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "D1"), shown(&s, "Budget", "D3")), ("7".into(), "9".into()));
}

#[test]
fn locked_cells_and_the_last_sheet_stay() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "cell.set", json!({"cell": "B2", "input": "1"}));
    run(&mut s, "review.protectSheet", json!({}));
    compare(&mut s, &data);
    assert!(s.execute("review.accept", json!({"index": 0})).is_err());
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 1}));
    assert_eq!(shown(&s, "Budget", "B2"), "1");
}

/// The differences as `kind what range`.
fn listed(s: &mut Session) -> Vec<String> {
    let r = run(s, "review.revisions", json!({}));
    let text = |v: &Json| v.as_str().unwrap_or("").to_string();
    r["changes"].as_array().unwrap().iter().map(|c| format!("{} {} {}", text(&c["kind"]), text(&c["what"]), text(&c["range"]))).collect()
}

#[test]
fn inserted_and_deleted_rows_and_columns_are_one_difference_each() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "home.insertRows", json!({"rows": "3:4"}));
    run(&mut s, "range.setValues", json!({"range": "A3:B4", "values": [["Water", 30], ["Light", 40]]}));
    run(&mut s, "home.insertColumns", json!({"cols": "B:B"}));
    run(&mut s, "cell.set", json!({"cell": "B1", "input": "Note"}));
    run(&mut s, "cell.set", json!({"cell": "C2", "input": "125"}));
    compare(&mut s, &data);
    assert_eq!(listed(&mut s), ["deleted columns B:B", "changed cells C2", "deleted rows 3:4"]);
    let r = run(&mut s, "review.revisions", json!({}));
    assert_eq!((&r["changes"][2]["now"]["text"], &r["changes"][2]["onlyIn"]), (&json!("Water"), &json!("book")));
    // A rejected one stays out of the list when others go and lines move.
    run(&mut s, "review.reject", json!({"index": 1}));
    run(&mut s, "home.insertRows", json!({"rows": "1:1"}));
    run(&mut s, "cell.set", json!({"cell": "A1", "input": "Title"}));
    assert_eq!(listed(&mut s), ["deleted rows 1:1", "deleted columns B:B", "deleted rows 4:5"]);
    assert_eq!(run(&mut s, "review.accept", json!({"index": 2})), json!({"left": 2}));
    assert_eq!((shown(&s, "Budget", "A4"), shown(&s, "Budget", "C5")), ("Food".into(), "205".into()));
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "B1"), shown(&s, "Budget", "B2"), shown(&s, "Budget", "B4")), ("Cost".into(), "125".into(), "205".into()));
}

#[test]
fn a_deleted_row_comes_back_with_the_formulas_that_read_it() {
    let mut s = book();
    run(&mut s, "home.numberFormat", json!({"range": "B3", "code": "0.00"}));
    run(&mut s, "cell.set", json!({"cell": "D5", "input": "=B3+1"}));
    run(&mut s, "formulas.defineName", json!({"name": "FoodCost", "refersTo": "=Budget!$B$3"}));
    run(&mut s, "cell.set", json!({"cell": "E1", "input": "=FoodCost"}));
    run(&mut s, "home.insertSheet", json!({"name": "Other"}));
    run(&mut s, "cell.set", json!({"cell": "A1", "input": "=Budget!B3*2"}));
    run(&mut s, "sheet.activate", json!({"sheet": "Budget"}));
    let data = file_of(&s);
    run(&mut s, "home.deleteRows", json!({"rows": "3:3"}));
    run(&mut s, "cell.set", json!({"cell": "A2", "input": "Rents"}));
    assert_eq!((shown(&s, "Other", "A1"), shown(&s, "Budget", "B3")), ("#REF!".into(), "120".into()));
    for p in [json!({"index": 1}), json!({"all": true})] {
        compare(&mut s, &data);
        assert_eq!(listed(&mut s), ["changed cells A2", "inserted rows 3:3"]);
        let all = p.get("all").is_some();
        assert_eq!(run(&mut s, "review.accept", p), json!({"left": usize::from(!all)}));
        assert_eq!((shown(&s, "Budget", "B3"), shown(&s, "Budget", "B4"), shown(&s, "Budget", "D5")), ("80.00".into(), "200".into(), "81".into()));
        assert_eq!((shown(&s, "Other", "A1"), shown(&s, "Budget", "A2")), ("160".into(), if all { "Rent" } else { "Rents" }.into()));
        assert_eq!(shown(&s, "Budget", "E1"), "80", "names aren't compared, but this one lost its cell");
        run(&mut s, "edit.undo", json!({}));
    }
}

#[test]
fn rejected_rows_stay_as_they_are() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "home.deleteRows", json!({"rows": "2:2"}));
    run(&mut s, "cell.set", json!({"cell": "B2", "input": "81"}));
    compare(&mut s, &data);
    assert_eq!(listed(&mut s), ["inserted rows 2:2", "changed cells B2"]);
    assert_eq!(run(&mut s, "review.reject", json!({"index": 0})), json!({"left": 1}));
    assert_eq!(run(&mut s, "review.accept", json!({"all": true})), json!({"left": 0}));
    assert_eq!((shown(&s, "Budget", "A2"), shown(&s, "Budget", "B2"), shown(&s, "Budget", "B3")), ("Food".into(), "80".into(), "80".into()));
}

#[test]
fn a_protected_sheet_only_loses_the_rows_it_allows() {
    let mut s = book();
    let data = file_of(&s);
    run(&mut s, "home.deleteRows", json!({"rows": "3:3"}));
    run(&mut s, "home.insertRows", json!({"rows": "2:2"}));
    run(&mut s, "range.setValues", json!({"range": "A2:B2", "values": [["New", 1]]}));
    run(&mut s, "home.lockCell", json!({"range": "2:2", "on": false}));
    run(&mut s, "review.protectSheet", json!({"insertRows": true, "deleteRows": true}));
    compare(&mut s, &data);
    assert_eq!(listed(&mut s), ["deleted rows 2:2", "inserted rows 4:4"]);
    assert!(s.execute("review.accept", json!({"index": 1})).is_err(), "its cells would be locked");
    assert_eq!(run(&mut s, "review.accept", json!({"all": true}))["left"], json!(1), "the deleted row");
    assert_eq!(shown(&s, "Budget", "A2"), "Rent");
}
