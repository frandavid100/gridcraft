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
    assert_eq!((&r["name"], &r["byPosition"], &r["truncated"]), (&json!("old.xlsx"), &json!(true), &json!(false)));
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
