use super::{
    Cell, CellRef, EngineError, Formula, Json, MAX_ROWS, RangeRef, Result, Session, StyleId, Value, bad, bool_param, cell_param_on, edit, json,
    locked_cell_error, str_param, target_range, target_ranges, target_sheet,
};

// ---------------------------------------------------------------- entry

/// Typing `=PY(` doesn't make a Python cell; this says what does.
pub(crate) const PY_FORMULA: &str = "Python cells are made with the python.set command (the code as `code`), not by typing =PY(…).";

/// Whether typing `input` into a cell is meant as a formula: `=…`, or `+…`/`-…` when the entry
/// isn't a number on its own, as Excel takes `+5+4` and `+SUM(1)` (see
/// [`gridcraft_core::parse::starts_formula`]). A `+…`/`-…` entry that doesn't parse as a formula
/// still enters as text (`--`), see [`input_to_cell`].
pub(crate) fn is_formula_input(input: &str) -> bool {
    gridcraft_core::parse::starts_formula(input)
}

/// What typing `input` into a cell produces (constant or formula, plus an automatic number
/// format). Inherits the destination's cell, row or column style, including its number
/// format, before parsing. Errors when the formula can't be parsed.
pub(crate) fn input_to_cell(input: &str, sheet: usize, at: CellRef, wb: &mut gridcraft_model::Workbook) -> Result<Option<Cell>> {
    let style = wb.sheet(sheet).map(|sh| sh.style_id(at)).unwrap_or_default();
    if input.is_empty() {
        let c = Cell { value: Value::Empty, formula: None, style, py: None, rich: None };
        return Ok(if c.is_blank() { None } else { Some(c) });
    }
    let fmt_is_text = wb.styles.get(style).num_fmt.as_str() == "@";
    if fmt_is_text {
        return Ok(Some(Cell { value: gridcraft_core::cap_value(Value::text(input)), formula: None, style, py: None, rich: None }));
    }
    let is_formula = is_formula_input(input);
    if is_formula && gridcraft_model::python::is_py_formula(input) {
        return Err(EngineError::Other(PY_FORMULA.into()));
    }
    // As in Excel, a `+` or `-` entry is a formula when it reads as one (`+5+4` enters `=+5+4`)
    // and text when it doesn't (`--`, `+49 170 1234567`); only `=` entries are refused.
    if is_formula
        && !input.starts_with('=')
        && let Ok(cell) = input_to_cell(&format!("={input}"), sheet, at, wb)
    {
        return Ok(cell);
    }
    if input.starts_with('=') {
        let body = input.strip_prefix('=').unwrap_or(input);
        let expr = wb.name_call_case(parse_typed_formula(body)?);
        check_arg_counts(&expr)?;
        let mut cell = Cell::formula(Formula::from_expr(expr));
        cell.style = style;
        // Formulas whose result is a date/time get a format from functions like TODAY().
        if wb.styles.get(style).num_fmt.as_str() == "General" {
            let f = cell.formula.as_ref().map(|f| f.text.to_ascii_uppercase()).unwrap_or_default();
            let auto = if f.starts_with("TODAY(")
                || f.starts_with("DATE(")
                || f.starts_with("EDATE(")
                || f.starts_with("EOMONTH(")
                || f.starts_with("WORKDAY(")
            {
                Some("m/d/yyyy")
            } else if f.starts_with("NOW(") {
                Some("m/d/yyyy h:mm")
            } else if f.starts_with("TIME(") {
                Some("h:mm AM/PM")
            } else {
                None
            };
            if let Some(code) = auto {
                cell.style = wb.styles.derive(style, |s| s.num_fmt = gridcraft_model::NumFmt::new(code));
            }
        }
        return Ok(Some(cell));
    }
    let mut parsed = gridcraft_core::parse::parse_input(input, wb.date_system);
    // Excel cuts typed text to 32,767 characters (after any leading apostrophe is dropped).
    parsed.value = gridcraft_core::cap_value(parsed.value);
    // Like Excel's automatic percent entry: a bare number of 1 or more typed into a cell already
    // formatted as a percentage is a percent (3 -> 3%); smaller numbers are taken as fractions.
    if parsed.format.is_none()
        && !input.contains('%')
        && crate::display::number_format(wb.styles.get(style).num_fmt.as_str()).is_percent()
        && let Value::Number(n) = parsed.value
        && n.abs() >= 1.0
    {
        parsed.value = Value::Number(n / 100.0);
    }
    let mut style = style;
    if let Some(code) = parsed.format
        && wb.styles.get(style).num_fmt.as_str() == "General"
    {
        style = wb.styles.derive(style, |s| s.num_fmt = gridcraft_model::NumFmt::new(code));
    }
    // Wrap text automatically when the input has line breaks (Alt+Enter).
    if input.contains('\n') && !wb.styles.get(style).align.wrap {
        style = wb.styles.derive(style, |s| s.align.wrap = true);
    }
    Ok(Some(Cell { value: parsed.value, formula: None, style, py: None, rich: None }))
}

/// Parses a formula as it is typed (without the `=`). Excel closes missing parentheses for you,
/// and refuses a formula that still doesn't parse.
pub(crate) fn parse_typed_formula(body: &str) -> Result<gridcraft_formula::Expr> {
    // Excel closes missing parentheses for you.
    let parsed = gridcraft_formula::parse_closing_parens(body, gridcraft_formula::parse);
    parsed.map_err(|e| EngineError::Other(format!("There's a problem with this formula: {e}")))
}

/// Like Excel, a formula that calls a built-in function with too few or too many arguments is
/// refused when it's entered, rather than stored to show `#VALUE!`. Functions the registry doesn't
/// hold (special forms like LET, LAMBDA, OFFSET, INDIRECT, SUBTOTAL), defined LAMBDA names and
/// unknown functions are skipped.
pub(crate) fn check_arg_counts(expr: &gridcraft_formula::Expr) -> Result<()> {
    let mut bad = None;
    expr.walk(&mut |e| {
        if bad.is_none()
            && let gridcraft_formula::Expr::Call(name, args) = e
            && let Some(spec) = gridcraft_functions::lookup(name)
            && !spec.accepts(args.len())
        {
            let few = args.len() < spec.min_args;
            bad = Some(format!("{} has too {} arguments. Use {}", spec.name, if few { "few" } else { "many" }, spec.signature));
        }
    });
    match bad {
        Some(msg) => Err(EngineError::Other(msg)),
        None => Ok(()),
    }
}

pub(super) fn cell_set(s: &mut Session, p: &Json) -> Result<Json> {
    let sheet = target_sheet(s, p)?;
    let at = match cell_param_on(s, p, "cell", sheet)? {
        Some(c) => c,
        None => s.doc()?.selection.active,
    };
    // Both spellings take a string, number or boolean, as typed (#697).
    let input = p.get("input").or_else(|| p.get("value")).map(json_to_input).ok_or_else(|| bad("cell.set", "missing `input` (or `value`)"))?;
    let array = bool_param(p, "array").unwrap_or(false);
    let in_place = bool_param(p, "inPlace").unwrap_or(false);
    let d = s.doc()?;
    if let Some(sh) = d.wb.sheet(sheet)
        && sh.is_protected()
        && d.wb.styles.get(sh.style_id(at)).protection.locked
        && let Some(m) = locked_cell_error(sh, at, &d.unlocked_ranges)
    {
        return Err(EngineError::Other(m));
    }
    let active_sheet = s.doc()?.wb.active_sheet();
    edit(s, |cx| {
        cx.entry = true;
        if array {
            // Legacy Ctrl+Shift+Enter array formula over the selection, when the selection holds
            // the cell; a cell elsewhere (or on another sheet) gets a one-cell array.
            let selected = cx.sel.current();
            let range = if sheet == active_sheet && selected.contains(at) { selected } else { RangeRef::cell(at) };
            let mut cell = input_to_cell(&input, sheet, range.start, &mut cx.wb)?.unwrap_or_default();
            // Excel forms no array from a constant: every cell of the selection takes the value.
            if cell.formula.is_none() && !range.is_single() {
                if range.count() > crate::fill::MAX_FILL_CELLS {
                    return Err(EngineError::Other("That selection is too large to fill.".into()));
                }
                let mut by_style: std::collections::HashMap<StyleId, Option<Cell>> = std::collections::HashMap::new();
                for c in range.iter() {
                    let style = cx.wb.sheet(sheet).map(|sh| sh.style_id(c)).unwrap_or_default();
                    let filled = match by_style.get(&style) {
                        Some(filled) => filled.clone(),
                        None => {
                            let filled = input_to_cell(&input, sheet, c, &mut cx.wb)?;
                            by_style.insert(style, filled.clone());
                            filled
                        }
                    };
                    let sh = cx.sheet_mut(sheet)?;
                    match filled {
                        Some(f) => {
                            sh.set_cell(c, f);
                            crate::cmd::data::grow_autofilter(sh, c);
                        }
                        None => {
                            sh.remove_cell(c);
                        }
                    }
                    cx.touch(sheet, c);
                }
                return Ok(Json::Null);
            }
            // A table header can't hold an array's value, and a table resizes under it.
            if !range.is_single() && cx.wb.sheet(sheet).is_some_and(|sh| sh.tables.iter().any(|t| t.range.intersects(&range))) {
                return Err(EngineError::Other("Multi-cell array formulas aren't allowed in tables.".into()));
            }
            if let Some(f) = cell.formula.as_mut() {
                std::sync::Arc::make_mut(f).array = Some(range);
            }
            let sh = cx.sheet_mut(sheet)?;
            // The array takes the whole range: other cells in it lose their contents. Walk the
            // cells the sheet holds rather than every address, so a whole-column array clears
            // all of its area, and mark each cleared cell so formulas reading it recalculate.
            let cleared: Vec<(CellRef, StyleId)> =
                sh.cells.iter_range(range).filter(|(c, x)| *c != range.start && x.has_content()).map(|(c, x)| (c, x.style)).collect();
            for &(c, style) in &cleared {
                sh.set_cell(c, Cell { style, ..Cell::default() });
            }
            sh.set_cell(range.start, cell);
            cx.touch(sheet, range.start);
            // The array's results land in every cell of the range, stored or not, so readers of
            // an empty result cell need the touch too. A huge range marks only the cells it held.
            if range.count() <= 1_000_000 {
                for c in range.iter() {
                    cx.touch(sheet, c);
                }
            } else {
                for (c, _) in cleared {
                    cx.touch(sheet, c);
                }
            }
            return Ok(Json::Null);
        }
        put_input(cx, sheet, at, &input, in_place)?;
        Ok(Json::Null)
    })?;
    let v = s.doc()?.wb.sheet(sheet).map(|sh| sh.value(at)).unwrap_or_default();
    Ok(json!({"cell": at.a1(), "value": v.display()}))
}

/// Types `input` into one cell.
fn put_input(cx: &mut crate::cmd::Ctx, sheet: usize, at: CellRef, input: &str, in_place: bool) -> Result<()> {
    let mut cell = input_to_cell(input, sheet, at, &mut cx.wb)?;
    let sh = cx.sheet_mut(sheet)?;
    // Text entered as it was, or edited in place, keeps the fonts of its parts.
    if let Some(c) = &mut cell
        && let Value::Text(text) = &c.value
        && let Some(rich) = sh.cell(at).and_then(Cell::rich_text)
        && (in_place || *text == rich.text)
    {
        c.rich = rich.edited(text).map(std::sync::Arc::new);
    }
    match cell {
        Some(c) => sh.set_cell(at, c),
        None => {
            sh.remove_cell(at);
        }
    }
    crate::cmd::data::grow_autofilter(sh, at);
    cx.touch(sheet, at);
    Ok(())
}

/// Types into many cells as one edit, calculated once: `cells` is a list of `[cell, input]`. A cell
/// that refuses its input stays as it was and is reported; the others are written.
pub(super) fn cells_set(s: &mut Session, p: &Json) -> Result<Json> {
    let sheet = target_sheet(s, p)?;
    let in_place = bool_param(p, "inPlace").unwrap_or(false);
    let list = p.get("cells").and_then(Json::as_array).ok_or_else(|| bad("cells.set", "missing `cells` (array of [cell, input])"))?;
    let mut cells = Vec::with_capacity(list.len());
    for one in list {
        let at = one.get(0).and_then(Json::as_str).and_then(CellRef::parse).ok_or_else(|| bad("cells.set", format!("not a cell: {one}")))?;
        let input = one.get(1).map(json_to_input).ok_or_else(|| bad("cells.set", format!("missing the input of {}", at.a1())))?;
        cells.push((at, input));
    }
    let d = s.doc()?;
    let sh = d.wb.sheet(sheet).ok_or(EngineError::NoDocument)?;
    let locked = |at: CellRef| {
        let locked = sh.is_protected() && d.wb.styles.get(sh.style_id(at)).protection.locked;
        if locked { locked_cell_error(sh, at, &d.unlocked_ranges) } else { None }
    };
    let mut refused: Vec<Json> = Vec::new();
    let mut allowed = Vec::with_capacity(cells.len());
    for (at, input) in cells {
        match locked(at) {
            Some(why) => refused.push(json!([at.a1(), why])),
            None => allowed.push((at, input)),
        }
    }
    if !allowed.is_empty() {
        edit(s, |cx| {
            cx.entry = true;
            for (at, input) in &allowed {
                if let Err(e) = put_input(cx, sheet, *at, input, in_place) {
                    refused.push(json!([at.a1(), e.to_string()]));
                }
            }
            Ok(())
        })?;
    }
    Ok(json!({"refused": refused}))
}

pub(crate) fn json_to_input(v: &Json) -> String {
    match v {
        Json::Null => String::new(),
        Json::Bool(b) => {
            if *b {
                "TRUE".into()
            } else {
                "FALSE".into()
            }
        }
        Json::Number(n) => n.to_string(),
        Json::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// How many converted strings `range.setValues` reports back, and how much of each input and
/// stored text: the report is a diagnostic, so a big write must not put a second copy of its data
/// in the result.
const MAX_REPORTED_CONVERSIONS: usize = 20;
const MAX_REPORTED_CHARS: usize = 32;

/// `text` cut to [`MAX_REPORTED_CHARS`] characters for the conversion report, with `…` when it was
/// cut. Counting characters keeps a multi-byte input whole.
fn clipped(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_REPORTED_CHARS).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

pub(super) fn range_set_values(s: &mut Session, p: &Json) -> Result<Json> {
    let sheet = target_sheet(s, p)?;
    let start = target_range(s, p)?.start;
    let Some(rows) = p.get("values").and_then(Json::as_array) else { return Err(bad("range.setValues", "missing `values` (array of rows)")) };
    // A string is run through typed input by default, which reads it with en-US rules: a caller
    // sending "05.04.2026" from a dd.mm.yyyy export got 4 May, and "2.500" became 2.5, in silence
    // (#2255). `parse: false` stores a string as the text it is; numbers, booleans and formulas
    // are unaffected either way.
    let parse = match p.get("parse") {
        None | Some(Json::Null) => true,
        Some(Json::Bool(b)) => *b,
        Some(other) => return Err(bad("range.setValues", format!("parse {other}: true or false"))),
    };
    if rows.len() > MAX_ROWS as usize {
        return Err(bad("range.setValues", "too many rows"));
    }
    let mut count = 0;
    // The strings typed input read as something other than the text given, for the result: a
    // caller can notice a "05.04.2026" that became a date without reading the file back (#2255).
    let mut converted: Vec<(CellRef, String)> = Vec::new();
    let mut converted_count = 0;
    edit(s, |cx| {
        cx.entry = true;
        for (ri, row) in rows.iter().enumerate() {
            let cols: Vec<&Json> = match row.as_array() {
                Some(a) => a.iter().collect(),
                None => vec![row],
            };
            for (ci, v) in cols.iter().enumerate() {
                let Some(at) = start.offset(ri as i64, ci as i64) else { continue };
                let input = json_to_input(v);
                let cell = match v {
                    Json::Number(n) => Some(Cell {
                        value: Value::number(n.as_f64().unwrap_or(0.0)),
                        formula: None,
                        style: cx.wb.sheet(sheet).map(|sh| sh.style_id(at)).unwrap_or_default(),
                        py: None,
                        rich: None,
                    }),
                    Json::Bool(b) => Some(Cell {
                        value: Value::Bool(*b),
                        formula: None,
                        style: cx.wb.sheet(sheet).map(|sh| sh.style_id(at)).unwrap_or_default(),
                        py: None,
                        rich: None,
                    }),
                    // Text as given: no date or number reading, and a leading `'` is part of the
                    // text rather than the marker that makes it text. A formula is still a
                    // formula, which is what the ticket asks for and what `=` means in a cell.
                    Json::String(text) if !parse && !text.starts_with('=') => {
                        if text.is_empty() {
                            // An empty string clears the cell, as `null` and the default path do:
                            // an empty text cell is not blank, and a script clearing cells with
                            // `""` would leave cells `COUNTA` counts. The cell keeps its formatting.
                            input_to_cell("", sheet, at, &mut cx.wb)?
                        } else {
                            let mut style = cx.wb.sheet(sheet).map(|sh| sh.style_id(at)).unwrap_or_default();
                            // Line breaks still turn on Wrap Text, as typed input does.
                            if text.contains('\n') && !cx.wb.styles.get(style).align.wrap {
                                style = cx.wb.styles.derive(style, |s| s.align.wrap = true);
                            }
                            Some(Cell {
                                value: gridcraft_core::cap_value(Value::Text(text.as_str().into())),
                                formula: None,
                                style,
                                py: None,
                                rich: None,
                            })
                        }
                    }
                    _ => input_to_cell(&input, sheet, at, &mut cx.wb)?,
                };
                // A string that became a formula was written as one (`=`), which is deliberate;
                // only a number (dates and times included), boolean or error is a reading of the
                // string and worth reporting.
                if let Some(c) = &cell
                    && matches!(v, Json::String(_))
                    && c.formula.is_none()
                    && matches!(c.value, Value::Number(_) | Value::Bool(_) | Value::Error(_))
                {
                    converted_count += 1;
                    if converted.len() < MAX_REPORTED_CONVERSIONS {
                        converted.push((at, input.clone()));
                    }
                }
                let sh = cx.sheet_mut(sheet)?;
                match cell {
                    Some(c) => sh.set_cell(at, c),
                    None => {
                        sh.remove_cell(at);
                    }
                }
                crate::cmd::data::grow_autofilter(sh, at);
                cx.touch(sheet, at);
                count += 1;
            }
        }
        Ok(())
    })?;
    let d = s.doc()?;
    let reported: Vec<Json> =
        d.wb.sheet(sheet)
            .map(|sh| {
                converted
                .iter()
                .map(|(at, input)| json!({"cell": at.a1(), "input": clipped(input), "stored": clipped(&crate::display::cell_text(&d.wb, sh, *at))}))
                .collect()
            })
            .unwrap_or_default();
    Ok(json!({"cells": count, "convertedCount": converted_count, "converted": reported}))
}

pub(super) fn range_fill(s: &mut Session, p: &Json) -> Result<Json> {
    let sheet = target_sheet(s, p)?;
    let ranges = target_ranges(s, p)?;
    let input = str_param(p, "input").unwrap_or("").to_string();
    let origin = s.doc()?.selection.active;
    edit(s, |cx| {
        cx.entry = true;
        // Each cell gets what typing the input there gives: the automatic number format where
        // it's General, its own format otherwise, text where it's Text. That depends only on
        // the cell's style, so the input is parsed once per style.
        let mut by_style: std::collections::HashMap<StyleId, Option<Cell>> = std::collections::HashMap::new();
        for r in &ranges {
            if r.count() > 2_000_000 {
                return Err(bad("range.fill", "range too large"));
            }
            let skip = cx.wb.sheet(sheet).map(|sh| super::filtered_rows(sh, *r)).unwrap_or_default();
            for at in r.iter() {
                if skip.contains(&at.row) {
                    continue;
                }
                let style = cx.wb.sheet(sheet).map(|sh| sh.style_id(at)).unwrap_or_default();
                let base = match by_style.get(&style) {
                    Some(c) => c.clone(),
                    None => {
                        let c = input_to_cell(&input, sheet, at, &mut cx.wb)?;
                        by_style.insert(style, c.clone());
                        c
                    }
                };
                let mut cell = base.unwrap_or_default();
                if let Some(f) = &cell.formula
                    && let Some(e) = f.expr()
                {
                    let shifted = gridcraft_formula::adjust::shift_relative(e, at.row as i64 - origin.row as i64, at.col as i64 - origin.col as i64);
                    cell.formula = Some(std::sync::Arc::new(Formula::from_expr(shifted)));
                }
                let sh = cx.sheet_mut(sheet)?;
                sh.set_cell(at, cell);
                crate::cmd::data::grow_autofilter(sh, at);
                cx.touch(sheet, at);
            }
        }
        Ok(Json::Null)
    })
}

#[cfg(test)]
mod percent_tests {
    use crate::Session;
    use serde_json::json;

    /// A percentage is what the format makes of the number, not the sign its code ends with.
    #[test]
    fn a_number_typed_into_a_percentage_is_one() {
        for (format, input, value) in [("0.0\\%", "7.7", 7.7), ("0.0\"%\"", "7.7", 7.7), ("0%_)", "15", 0.15), ("0%", "15", 0.15)] {
            let mut s = Session::new();
            s.execute("file.new", json!({})).unwrap();
            s.execute("cell.set", json!({"cell": "A1", "input": "1"})).unwrap();
            s.execute("home.numberFormat", json!({"range": "A1", "format": format})).unwrap();
            s.execute("cell.set", json!({"cell": "A1", "input": input})).unwrap();
            let at = gridcraft_core::CellRef::new(0, 0);
            assert_eq!(s.doc().unwrap().wb.sheets[0].value(at), gridcraft_core::Value::Number(value), "{format}");
        }
    }
}

#[cfg(test)]
mod many_cells_tests {
    use crate::Session;
    use serde_json::{Value as Json, json};

    fn book() -> Session {
        let mut s = Session::new();
        s.execute("file.new", json!({})).unwrap();
        s.execute("range.setValues", json!({"range": "A1", "values": [["Name", "Amount"], ["a", 1], ["b", 2], ["c", 3]]})).unwrap();
        s.execute("home.numberFormat", json!({"range": "D2", "format": "@"})).unwrap();
        s
    }

    fn cells() -> Vec<(&'static str, Json)> {
        vec![
            ("B3", json!("20")),
            ("C2", json!("=SUM(B2:B4)")),
            ("C9", json!("=C2*2")),
            ("D2", json!("007")),
            ("D3", json!("1/2/2024")),
            ("D4", json!("'007")),
            ("A4", json!("")),
            ("E1", json!(12.5)),
            ("E2", json!(true)),
            ("E3", json!("15%")),
        ]
    }

    /// Together or one by one, the cells end the same, calculated, and one undo takes them back.
    #[test]
    fn many_cells_end_as_typed_one_by_one() {
        let (mut one, mut all) = (book(), book());
        let before = all.doc().unwrap().wb.clone();
        for (cell, input) in cells() {
            one.execute("cell.set", json!({"cell": cell, "input": input})).unwrap();
        }
        let out = all.execute("cells.set", json!({"cells": cells()})).unwrap();
        assert_eq!(out, json!({"refused": []}));
        let list = |s: &Session| {
            let wb = &s.doc().unwrap().wb;
            wb.sheets[0]
                .cells
                .iter()
                .map(|(at, c)| (at, c.value.clone(), c.formula.as_ref().map(|f| f.text.clone()), wb.styles.get(c.style).clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(list(&all), list(&one));
        assert_eq!(all.doc().unwrap().wb.sheets[0].value(gridcraft_core::CellRef::parse("C9").unwrap()), gridcraft_core::Value::Number(48.0));
        all.execute("edit.undo", json!({})).unwrap();
        assert!(
            std::sync::Arc::ptr_eq(&before, &all.doc().unwrap().wb) || before.sheets[0].cells.iter().eq(all.doc().unwrap().wb.sheets[0].cells.iter())
        );
    }

    /// A cell that refuses its input is named and the rest are written.
    #[test]
    fn a_refused_cell_does_not_stop_the_others() {
        let mut s = book();
        s.execute("home.formatCells", json!({"range": "B2", "style": {"protection": {"locked": false}}})).unwrap();
        s.execute("review.protectSheet", json!({})).unwrap();
        let out = s.execute("cells.set", json!({"cells": [["B3", "9"], ["B2", "7"]]})).unwrap();
        assert_eq!(out["refused"][0][0], "B3");
        assert_eq!(out["refused"].as_array().unwrap().len(), 1);
        s.execute("review.unprotectSheet", json!({})).unwrap();
        let out = s.execute("cells.set", json!({"cells": [["B3", "=SUM(("], ["B4", "8"]]})).unwrap();
        assert_eq!(out["refused"][0][0], "B3");
        let sh = &s.doc().unwrap().wb.sheets[0];
        let value = |a: &str| sh.value(gridcraft_core::CellRef::parse(a).unwrap());
        assert_eq!([value("B2"), value("B3"), value("B4")], [7.0, 2.0, 8.0].map(gridcraft_core::Value::Number));
    }
}
