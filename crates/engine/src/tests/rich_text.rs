//! Text with several fonts in one cell under edits.

use std::sync::Arc;

use gridcraft_core::{CellRef, Value};
use gridcraft_model::{Cell, Font, RichText, TextRun};
use serde_json::json;

use super::s;
use crate::Session;

/// `A1` holds "one two" with "two" in bold.
fn planted() -> Session {
    let mut s = s();
    let d = s.doc_mut().unwrap();
    let mut wb = (*d.wb).clone();
    let bold = Font { bold: true, ..Font::default() };
    let runs = vec![TextRun { len: 4, font: None, source: None }, TextRun { len: 3, font: Some(bold), source: None }];
    let rich = RichText::new("one two".into(), runs).map(Arc::new);
    wb.sheet_mut(0).unwrap().set_cell(CellRef::new(0, 0), Cell { rich, ..Cell::value(Value::text("one two")) });
    d.wb = Arc::new(wb);
    s
}

fn runs(s: &Session, cell: &str) -> Vec<(String, bool, bool)> {
    let wb = &s.doc().unwrap().wb;
    let Some(cell) = wb.sheet(0).unwrap().cell(CellRef::parse(cell).unwrap()) else { return vec![] };
    let own = &wb.styles.get(cell.style).font;
    let Some(rich) = cell.rich_text() else { return vec![] };
    rich.spans().into_iter().map(|(t, r)| (t.to_string(), r.font.as_ref().unwrap_or(own).bold, r.font.as_ref().unwrap_or(own).italic)).collect()
}

fn is(t: &[(&str, bool, bool)]) -> Vec<(String, bool, bool)> {
    t.iter().map(|(t, b, i)| (t.to_string(), *b, *i)).collect()
}

#[test]
fn the_parts_keep_their_fonts_when_the_text_is_edited_but_not_when_it_is_replaced() {
    let mut s = planted();
    s.execute("cell.set", json!({"cell": "A1", "input": "one two three", "inPlace": true})).unwrap();
    assert_eq!(runs(&s, "A1"), is(&[("one ", false, false), ("two three", true, false)]));
    s.execute("cell.set", json!({"cell": "A1", "input": "one two three"})).unwrap();
    assert_eq!(runs(&s, "A1").len(), 2, "entering the same text changes nothing");
    s.execute("cell.set", json!({"cell": "A1", "input": "one two"})).unwrap();
    assert!(runs(&s, "A1").is_empty());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(runs(&s, "A1").len(), 2);
}

#[test]
fn the_parts_move_with_the_cell() {
    let two = is(&[("one ", false, false), ("two", true, false)]);
    let mut s = planted();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("edit.copy", json!({})).unwrap();
    s.execute("selection.set", json!({"range": "C3"})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    assert_eq!(runs(&s, "C3"), two);
    s.execute("home.insertRows", json!({"range": "1:1"})).unwrap();
    assert_eq!(runs(&s, "A2"), two);
}

#[test]
fn a_format_for_the_cell_reaches_its_parts() {
    let mut s = planted();
    s.execute("selection.set", json!({"range": "A1"})).unwrap();
    s.execute("home.italic", json!({})).unwrap();
    assert_eq!(runs(&s, "A1"), is(&[("one ", false, true), ("two", true, true)]));
    s.execute("edit.clearFormats", json!({"range": "A1"})).unwrap();
    assert!(runs(&s, "A1").is_empty());
}
