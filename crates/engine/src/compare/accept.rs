//! Taking the compared file's side of a difference into the open workbook.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gridcraft_core::{CellRef, Value};
use gridcraft_formula::{Expr, SheetSel};
use gridcraft_model::{Cell, DefinedName, Formula, Sheet, StyleId, StyleTable, Visibility, Workbook};

use super::{Change, ChangeKind, Compare, Content, What, all, differing};
use crate::cmd::Ctx;
use crate::{EngineError, Result};

/// The styles of the compared workbook in the open one's table.
#[derive(Default)]
struct Styles(HashMap<StyleId, StyleId>);

impl Styles {
    fn map(&mut self, id: StyleId, from: &StyleTable, to: &mut StyleTable) -> StyleId {
        *self.0.entry(id).or_insert_with(|| to.intern(from.get(id).clone()))
    }
}

/// Whether a formula reads a workbook it is linked to (`[1]Sheet1!A1`): the number is a place in
/// its own workbook's list of links, so in another one it would read some other file.
fn linked(f: &Formula) -> bool {
    let outside = |s: &str| s.starts_with('[') && !s.starts_with("[0]");
    let Some(e) = &f.expr else { return f.text.contains('[') };
    let mut found = false;
    e.walk(&mut |x| {
        found |= match x {
            Expr::Ref(r) => match &r.sheet {
                SheetSel::Current => false,
                SheetSel::Named(n) => outside(n),
                SheetSel::Span(a, b) => outside(a) || outside(b),
            },
            Expr::Name(n) => outside(n),
            _ => false,
        }
    });
    found
}

/// The files a workbook is linked to, in the order its formulas number them.
fn links(wb: &Workbook) -> Vec<String> {
    let Some(p) = wb.preserved.as_deref() else { return vec![] };
    let list = p.elements.iter().find(|e| e.slot == "externalReferences").map_or("", |e| e.xml.as_str());
    let target = |id: &str| {
        let rel = p.rels.iter().find(|r| r.id == id)?;
        let part = p.parts.iter().find(|q| q.name.trim_start_matches('/').eq_ignore_ascii_case(rel.target.trim_start_matches('/')))?;
        part.rels.iter().find(|r| r.external).map(|r| r.target.clone())
    };
    // One without a file has no match in another workbook.
    list.split("r:id=\"").skip(1).filter_map(|x| x.split('"').next()).map(|id| target(id).unwrap_or_default()).collect()
}

/// Whether both workbooks are linked to the same files in the same order, as two versions of one
/// are: a linked formula then reads the same in either.
fn same_links(a: &Workbook, b: &Workbook) -> bool {
    let (a, b) = (links(a), links(b));
    !a.is_empty() && a == b && a.iter().all(|t| !t.is_empty())
}

const LINKED: &str = "This formula reads another workbook, through a link the open workbook doesn't have.";

/// Takes the file's side of one difference, all of it or nothing.
pub(crate) fn accept(cx: &mut Ctx, c: &Compare, change: &Change) -> Result<()> {
    match (change.what, change.kind) {
        (What::Cells, _) => {
            let Some(range) = change.range else { return Ok(()) };
            let (Some(now), Some(before)) = (cx.wb.sheet(change.sheet), sheet_named(&c.other, &change.name)) else { return Ok(()) };
            let cells: Vec<CellRef> = differing(now, before).map(|d| d.0).filter(|x| range.contains(*x)).collect();
            take_cells(cx, c, change.sheet, &cells, &mut Styles::default(), false).map(|_| ())
        }
        (What::Sheet, ChangeKind::Deleted) => {
            check_structure(&cx.wb)?;
            if !can_lose(&cx.wb, change.sheet) {
                return Err(EngineError::Other("A workbook must contain at least one visible worksheet.".into()));
            }
            crate::cmd::sheet::remove_sheet(cx, change.sheet)
        }
        (What::Sheet, _) => {
            check_structure(&cx.wb)?;
            bring_sheet(cx, c, &change.name, change.sheet)
        }
    }
}

/// Takes the file's side of every difference it can: not cells locked on a protected sheet, nor
/// formulas linked to other workbooks, nor the last visible sheet.
pub(crate) fn accept_all(cx: &mut Ctx, c: &Compare) -> Result<()> {
    let mut styles = Styles::default();
    // Cells an array formula filled come to light when it goes, so the cells take another pass.
    for _ in 0..3 {
        let mut taken = 0;
        for si in 0..cx.wb.sheets.len() {
            let Some(now) = cx.wb.sheets.get(si).cloned() else { continue };
            let Some(before) = sheet_named(&c.other, &now.name) else { continue };
            let rejected = c.rejected_in(&now.name);
            let cells: Vec<CellRef> = differing(&now, before).map(|d| d.0).filter(|x| !rejected.iter().any(|r| r.contains(*x))).collect();
            if !cells.is_empty() {
                taken += take_cells(cx, c, si, &cells, &mut styles, true)?;
            }
        }
        if taken == 0 {
            break;
        }
    }
    if cx.wb.protected_structure {
        return Ok(());
    }
    let sheets =
        |wb: &Workbook, kind: ChangeKind| -> Vec<Change> { all(wb, c).into_iter().filter(|x| x.what == What::Sheet && x.kind == kind).collect() };
    // From the last, so that those that go together keep the file's order and the places hold.
    for x in sheets(&cx.wb, ChangeKind::Inserted).iter().rev() {
        // One whose tables' names are taken is left in the list.
        if table_conflict(&cx.wb, &c.other, &x.name).is_none() {
            bring_sheet(cx, c, &x.name, x.sheet)?;
        }
    }
    for x in sheets(&cx.wb, ChangeKind::Deleted).iter().rev() {
        if can_lose(&cx.wb, x.sheet) {
            crate::cmd::sheet::remove_sheet(cx, x.sheet)?;
        }
    }
    Ok(())
}

fn sheet_named<'a>(wb: &'a Workbook, name: &str) -> Option<&'a Arc<Sheet>> {
    wb.sheets.iter().find(|s| s.name.to_lowercase() == name.to_lowercase())
}

fn check_structure(wb: &Workbook) -> Result<()> {
    if wb.protected_structure { Err(EngineError::Other("The workbook is protected and cannot be changed.".into())) } else { Ok(()) }
}

/// Whether a visible sheet is left without sheet `i`.
fn can_lose(wb: &Workbook, i: usize) -> bool {
    wb.sheets.iter().enumerate().any(|(j, s)| j != i && s.visibility == Visibility::Visible)
}

/// Puts what the file has in `cells` of sheet `si`, which keep their format. With `skip`, one that
/// can't be changed is left as it is; without, it is an error. How many were changed.
fn take_cells(cx: &mut Ctx, c: &Compare, si: usize, cells: &[CellRef], styles: &mut Styles, skip: bool) -> Result<usize> {
    let Some(now) = cx.wb.sheet(si).cloned() else { return Ok(0) };
    let Some(before) = sheet_named(&c.other, &now.name) else { return Ok(0) };
    let protected = now.is_protected();
    let same_links = same_links(&cx.wb, &c.other);
    let mut taken = 0;
    for &at in cells {
        let old = now.cell(at);
        let locked = protected
            && cx.wb.styles.get(now.style_id(at)).protection.locked
            && crate::cmd::locked_cell_error(&now, at, cx.unlocked_ranges).is_some();
        // Without `skip`, the commit says why a locked cell can't change.
        if skip && locked {
            continue;
        }
        let new = before.cell(at).filter(|x| Content::of(x).is_some());
        if new.and_then(|x| x.formula.as_ref()).is_some_and(|f| linked(f)) {
            if !same_links {
                if skip {
                    continue;
                }
                return Err(EngineError::Other(LINKED.into()));
            }
            // A full calculation keeps the result it comes with.
            cx.structural = true;
        }
        let mut cell = new.cloned().unwrap_or_default();
        cell.style = match (old, new) {
            // A date or an amount in a cell without a format would show as a plain number.
            (Some(old), Some(new)) => {
                let format = &c.other.styles.get(new.style).num_fmt;
                if cx.wb.styles.get(old.style).num_fmt.as_str() == "General" && format.as_str() != "General" {
                    cx.wb.styles.derive(old.style, |s| s.num_fmt = format.clone())
                } else {
                    old.style
                }
            }
            (Some(old), None) => old.style,
            (None, Some(new)) => styles.map(new.style, &c.other.styles, &mut cx.wb.styles),
            (None, None) => continue,
        };
        // The cells an array formula fills: those it states, or those it filled when calculated.
        let area = |sheet: &Sheet, x: Option<&Cell>| {
            let f = x.and_then(|x| x.formula.as_ref())?;
            f.array.or_else(|| sheet.spill_ranges.get(&at).copied()).filter(|r| !r.is_single())
        };
        let (gone, comes) = (area(&now, old), area(before, new));
        // An array comes and goes whole.
        cx.structural |= gone.is_some() || comes.is_some();
        let sheet = cx.sheet_mut(si)?;
        if let Some(r) = comes {
            let values: Vec<CellRef> =
                sheet.cells.iter_range(r).filter(|(x, y)| *x != at && matches!(Content::of(y), Some(Content::Constant(_)))).map(|x| x.0).collect();
            for x in values {
                if let Some(y) = sheet.cells.get_mut(x) {
                    (y.value, y.rich) = (Value::Empty, None);
                }
            }
        }
        if new.is_none() && cell.style == StyleId::DEFAULT {
            sheet.remove_cell(at);
        } else {
            sheet.set_cell(at, cell);
        }
        cx.touch(si, at);
        taken += 1;
    }
    Ok(taken)
}

/// A table of the file's sheet `name` whose name something in the open workbook has.
fn table_conflict(wb: &Workbook, other: &Workbook, name: &str) -> Option<String> {
    let taken = |t: &str| wb.table(t).is_some() || wb.names.iter().any(|n| n.name.eq_ignore_ascii_case(t));
    sheet_named(other, name)?.tables.iter().map(|t| &t.name).find(|t| taken(t)).cloned()
}

/// Adds the file's sheet `name` at `at`, with its formats, tables, charts and pictures, its own
/// names and those its formulas use that the open workbook doesn't have. Formulas linked to other
/// workbooks come as their saved results unless both have the same links. What the file holds that GridCraft only keeps for saving
/// (ActiveX controls, embedded objects…) stays behind, as when a sheet is copied.
fn bring_sheet(cx: &mut Ctx, c: &Compare, name: &str, at: usize) -> Result<()> {
    let Some(source) = sheet_named(&c.other, name) else { return Ok(()) };
    if let Some(t) = table_conflict(&cx.wb, &c.other, name) {
        return Err(EngineError::Other(format!("The sheet has a table named {t}, and the open workbook uses that name.")));
    }
    let mut sh = (**source).clone();
    (sh.uid, sh.file_id, sh.preserved) = (gridcraft_model::SheetUid::fresh(), 0, None);
    let same_links = same_links(&cx.wb, &c.other);
    let mut styles = Styles::default();
    let mut used: HashSet<String> = HashSet::new();
    let places: Vec<CellRef> = sh.cells.iter().map(|x| x.0).collect();
    for x in places {
        let Some(cell) = sh.cells.get_mut(x) else { continue };
        cell.style = styles.map(cell.style, &c.other.styles, &mut cx.wb.styles);
        if !same_links && cell.formula.as_ref().is_some_and(|f| linked(f)) {
            cell.formula = None;
        }
        if let Some(e) = cell.formula.as_ref().and_then(|f| f.expr.as_ref()) {
            e.walk(&mut |x| {
                if let Expr::Name(n) = x {
                    used.insert(n.to_lowercase());
                }
            });
        }
    }
    for line in sh.cols.values_mut().chain(sh.rows.values_mut()) {
        line.style = line.style.map(|id| styles.map(id, &c.other.styles, &mut cx.wb.styles));
    }
    let count = sh.charts.len() + sh.images.len() + sh.shapes.len() + sh.slicers.len() + sh.controls.len();
    let ids = cx.wb.free_object_ids(count);
    if ids.len() < count {
        return Err(EngineError::Other("No free object ids are left for the sheet's objects.".into()));
    }
    let mut ids = ids.into_iter();
    let mut fresh = || ids.next().unwrap_or(u32::MAX);
    sh.charts.iter_mut().for_each(|o| o.id = fresh());
    sh.images.iter_mut().for_each(|o| o.id = fresh());
    sh.shapes.iter_mut().for_each(|o| o.id = fresh());
    sh.slicers.iter_mut().for_each(|o| o.id = fresh());
    sh.controls.iter_mut().for_each(|o| o.id = fresh());
    let mut table = cx.wb.sheets.iter().flat_map(|s| s.tables.iter().map(|t| t.id)).max().unwrap_or(0);
    for t in &mut sh.tables {
        table = table.saturating_add(1);
        t.id = table;
    }
    let from = c.other.sheets.iter().position(|s| Arc::ptr_eq(s, source));
    let has = |n: &DefinedName| cx.wb.names.iter().any(|x| x.scope.is_none() && x.name.eq_ignore_ascii_case(&n.name));
    let names: Vec<DefinedName> = c
        .other
        .names
        .iter()
        .filter(|n| (n.scope.is_some() && n.scope == from) || (n.scope.is_none() && used.contains(&n.name.to_lowercase()) && !has(n)))
        .map(|n| DefinedName { scope: n.scope.map(|_| at), ..n.clone() })
        .collect();
    let at = at.min(cx.wb.sheets.len());
    let active = cx.wb.active_sheet();
    {
        let mut all = cx.wb.names_mut();
        for scope in all.iter_mut().filter_map(|n| n.scope.as_mut()).filter(|s| **s >= at) {
            *scope += 1;
        }
        all.extend(names);
    }
    cx.wb.sheets.insert(at, Arc::new(sh));
    cx.wb.set_active_sheet(if active >= at { active + 1 } else { active });
    cx.structural = true;
    Ok(())
}
