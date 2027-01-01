use super::{
    Cell, CellRef, EngineError, Json, RangeRef, Result, Session, bad, bool_param, cell_param_on, col_param, data_target, edit, guess_header, json,
    ok, str_param, target_range, target_sheet,
};

// ---------------------------------------------------------------- tools

/// Most cells (rows times compared columns) one Remove Duplicates call reads.
const MAX_COMPARED_CELLS: u64 = 50_000_000;

pub(super) fn remove_duplicates(s: &mut Session, p: &Json) -> Result<Json> {
    let (sheet, r) = data_target(s, p, "data.removeDuplicates")?;
    let d = s.doc()?;
    let sh = d.wb.sheet(sheet).ok_or(EngineError::NoDocument)?;
    // Rows and columns past the data are blank: only the part with data is compared (whole
    // columns compared a million blank rows and reported them as removed duplicates).
    let r = sh.used_range().and_then(|u| r.intersection(&u)).unwrap_or(RangeRef::cell(r.start));
    let header = bool_param(p, "header").unwrap_or_else(|| guess_header(&d.wb, sh, r));
    let cols: Vec<u32> = p
        .get("columns")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(|c| col_param(Some(c), r.start.col)).collect())
        .unwrap_or_else(|| (r.start.col..=r.end.col).collect());
    // With no column to compare, every row key is empty: the first row would survive and every
    // other row would be deleted as a duplicate. A column outside the range compares data the
    // user didn't select. Excel refuses both.
    if cols.is_empty() || cols.iter().any(|c| !(r.start.col..=r.end.col).contains(c)) {
        return Err(bad("data.removeDuplicates", "`columns` must name at least one column of the range"));
    }
    // Rows are compared one by one, so a sparse sheet's enclosing rectangle is bounded like a list.
    if r.count() > MAX_COMPARED_CELLS {
        return Err(bad("data.removeDuplicates", "the range is too large"));
    }
    let start = r.start.row + header as u32;
    let mut removed = 0;
    let Some(body) = (start <= r.end.row).then(|| RangeRef::new(CellRef::new(start, r.start.col), r.end)) else {
        return Ok(json!({"removed": 0, "remaining": 0}));
    };
    edit(s, |cx| {
        let Some(sh) = cx.wb.sheet(sheet) else { return Ok(()) };
        super::sort::check_movable(sh, body)?;
        let mut seen = std::collections::HashSet::new();
        // Cells are compared by the text they show, as in Excel: the same date in two formats
        // isn't a duplicate, while 1.01 and 1.02 shown as 1.0 are.
        let shown = |c: CellRef| crate::display::format(&sh.value(c), cx.wb.styles.get(sh.style_id(c)).num_fmt.as_str(), &cx.wb).text;
        let (mut order, mut repeated) = (Vec::new(), Vec::new());
        for row in start..=r.end.row {
            let key: Vec<String> = cols.iter().map(|c| shown(CellRef::new(row, *c)).to_lowercase()).collect();
            if seen.insert(key) { &mut order } else { &mut repeated }.push(row - start);
        }
        removed = repeated.len();
        if removed == 0 {
            return Ok(());
        }
        // The rows that stay move up as a sort moves them, with their formulas, notes, links and
        // pictures; the repeated ones end up below them and are emptied.
        let first = start + order.len() as u32;
        order.extend(repeated);
        // A row hidden by hand stays hidden where it lands, and no other takes its place.
        let filtered = super::rows_hidden_by_filters(&cx.wb, sheet);
        let hidden: Vec<bool> = order.iter().map(|i| sh.is_row_hidden(start + i)).collect();
        super::sort::move_lines(cx, sheet, body, false, &order)?;
        let shm = cx.sheet_mut(sheet)?;
        if filtered.is_empty() && hidden.contains(&true) {
            for (row, hidden) in (start..).zip(hidden) {
                if hidden || shm.rows.contains_key(&row) {
                    shm.rows.entry(row).or_default().hidden = hidden && row < first;
                }
            }
        }
        for c in RangeRef::new(CellRef::new(first, r.start.col), r.end).iter() {
            shm.remove_cell(c);
            shm.comments.remove(&c);
            shm.hyperlinks.remove(&c);
        }
        // With every repeated row already at the bottom nothing moved, but these cells did change.
        cx.changed.extend(RangeRef::new(CellRef::new(first, r.start.col), r.end).iter().map(|c| (sheet, c)));
        Ok(())
    })?;
    let remaining = (r.end.row + 1 - start) as usize - removed;
    Ok(json!({"removed": removed, "remaining": remaining}))
}

pub(super) fn text_to_columns(s: &mut Session, p: &Json) -> Result<Json> {
    let r = target_range(s, p)?;
    let sheet = target_sheet(s, p)?;
    let mut delims: Vec<char> = p
        .get("delimiters")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(|d| d.as_str().and_then(|x| x.chars().next())).collect())
        .unwrap_or_else(|| vec!['\t']);
    if let Some(o) = str_param(p, "other").and_then(|o| o.chars().next()) {
        delims.push(o);
    }
    let fixed: Option<Vec<usize>> =
        p.get("fixedWidths").and_then(Json::as_array).map(|a| a.iter().filter_map(|x| x.as_u64().map(|v| v as usize)).collect());
    let consecutive = bool_param(p, "treatConsecutive").unwrap_or(false);
    let quote = str_param(p, "textQualifier").and_then(|q| q.chars().next()).unwrap_or('"');
    let dest = cell_param_on(s, p, "destination", sheet)?.unwrap_or(r.start);
    edit(s, |cx| {
        let Some(sh) = cx.wb.sheet(sheet) else { return Ok(()) };
        let mut out: Vec<(CellRef, String)> = Vec::new();
        for (i, row) in (r.start.row..=r.end.row).enumerate() {
            let text = sh.value(CellRef::new(row, r.start.col)).display();
            let parts: Vec<String> = match &fixed {
                Some(w) => {
                    let chars: Vec<char> = text.chars().collect();
                    let mut cuts = vec![0];
                    let mut breaks: Vec<usize> = w.iter().copied().filter(|x| *x > 0 && *x < chars.len()).collect();
                    breaks.sort_unstable();
                    breaks.dedup();
                    cuts.extend(breaks);
                    cuts.push(chars.len());
                    cuts.windows(2)
                        .map(|p| chars.get(p[0]..p[1]).map(|s| s.iter().collect::<String>().trim().to_string()).unwrap_or_default())
                        .collect()
                }
                None => split_delimited(&text, &delims, consecutive, quote),
            };
            for (j, part) in parts.into_iter().enumerate() {
                out.push((CellRef::new(dest.row + i as u32, dest.col + j as u32), part));
            }
        }
        for (c, t) in out {
            let cell = match crate::cmd::edit::input_to_cell(&t, sheet, c, &mut cx.wb) {
                Ok(cell) => cell,
                // `=PY(…)` doesn't make a Python cell (that takes python.set): the piece is kept
                // as text rather than lost.
                Err(_) if gridcraft_model::python::is_py_formula(&t) => {
                    let style = cx.wb.sheet(sheet).map(|sh| sh.style_id(c)).unwrap_or_default();
                    Some(Cell { value: gridcraft_core::Value::text(t.as_str()), formula: None, style, py: None, rich: None })
                }
                Err(_) => None,
            };
            let shm = cx.sheet_mut(sheet)?;
            match cell {
                Some(x) => shm.set_cell(c, x),
                None => {
                    shm.remove_cell(c);
                }
            }
            cx.changed.push((sheet, c));
        }
        Ok(())
    })?;
    ok()
}

pub(super) fn split_delimited(text: &str, delims: &[char], consecutive: bool, quote: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    let mut last_delim = false;
    let mut chars = text.chars().peekable();
    let mut at_start = true;
    while let Some(c) = chars.next() {
        if c == quote && (in_q || at_start) {
            at_start = false;
            last_delim = false;
            if in_q && chars.peek() == Some(&quote) {
                cur.push(quote);
                chars.next();
            } else {
                in_q = !in_q;
            }
            continue;
        }
        if !in_q && delims.contains(&c) {
            if consecutive && last_delim {
                continue;
            }
            out.push(std::mem::take(&mut cur));
            last_delim = true;
            at_start = true;
            continue;
        }
        last_delim = false;
        at_start = false;
        cur.push(c);
    }
    out.push(cur);
    out
}
