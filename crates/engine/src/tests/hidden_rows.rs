//! A sheet that hides every row its file does not write.

use std::sync::Arc;

use gridcraft_core::{CellRef, Value};
use gridcraft_model::{Cell, LineInfo};
use serde_json::json;

use super::s;
use crate::Session;

/// Rows 1 to 3 are shown, everything below is hidden.
fn planted() -> Session {
    let mut s = s();
    let d = s.doc_mut().unwrap();
    let mut wb = (*d.wb).clone();
    let sh = wb.sheet_mut(0).unwrap();
    for r in 0..3 {
        sh.set_cell(CellRef::new(r, 0), Cell::value(Value::Number(f64::from(r))));
        sh.rows.insert(r, LineInfo::default());
    }
    sh.hide_other_rows();
    d.wb = Arc::new(wb);
    s
}

fn heights(s: &Session, rows: &[u32]) -> Vec<f32> {
    let wb = &s.doc().unwrap().wb;
    rows.iter().map(|r| wb.sheet(0).unwrap().row_height(r - 1)).collect()
}

#[test]
fn shown_rows_stay_shown_and_the_rest_hidden_while_the_sheet_is_edited() {
    let mut s = planted();
    assert_eq!(heights(&s, &[1, 3, 4, 5000]), [20.0, 20.0, 0.0, 0.0]);
    s.execute("cell.set", json!({"cell": "A2", "input": "text"})).unwrap();
    s.execute("home.autofitRowHeight", json!({"rows": "1:3"})).unwrap();
    assert_eq!(heights(&s, &[1, 2, 3, 4]), [20.0, 20.0, 20.0, 0.0]);
    s.execute("home.insertRows", json!({"range": "2:2"})).unwrap();
    s.execute("home.insertRows", json!({"range": "1:1"})).unwrap();
    assert_eq!(heights(&s, &[1, 2, 3, 4, 5, 6]), [20.0, 20.0, 20.0, 20.0, 20.0, 0.0]);
    // Moving down stops at the last shown row.
    s.execute("selection.set", json!({"range": "A5"})).unwrap();
    s.execute("selection.move", json!({"dr": 1, "dc": 0})).unwrap();
    assert_eq!(s.doc().unwrap().selection.active, CellRef::new(4, 0));
}

#[test]
fn hidden_rows_can_be_shown_again() {
    let mut s = planted();
    s.execute("home.unhideRows", json!({"rows": "4:5"})).unwrap();
    assert_eq!(heights(&s, &[3, 4, 5, 6]), [20.0, 20.0, 20.0, 0.0]);
    s.execute("home.unhideRows", json!({"rows": "1:1048576"})).unwrap();
    assert_eq!(heights(&s, &[1, 5, 6, 1_048_576]), [20.0; 4]);
    assert!(s.doc().unwrap().wb.sheet(0).unwrap().rows.len() < 10, "without a line for every row");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(heights(&s, &[5, 6]), [20.0, 0.0]);
}
