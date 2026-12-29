//! Formulas that show the result their file had, because they give an error here.

use std::hash::{Hash, Hasher};

use gridcraft_core::Value;
use gridcraft_formula::Expr;
use gridcraft_model::Workbook;

use super::{FxHasher, HashMap, HashSet, Key};

/// How many names within names [`is_volatile`] follows.
const NAME_DEPTH: usize = 8;

pub(super) type VolatileNames = HashMap<(usize, String), bool>;

/// See [`super::Calc::recalc_opened`]. A structural edit moves formulas and shifts what they
/// read, and then everything is calculated again, so the formulas are not known by their place
/// but by what they are apart from it: their functions and constants, and the result they show.
#[derive(Clone, Debug, Default)]
pub(super) struct HeldResults {
    /// The file is being opened: any formula can keep the result it has.
    pub(super) opening: bool,
    formulas: HashSet<u64>,
    /// In a pass: the formulas that must be calculated ([`super::Calc::find_stale`]).
    pub(super) stale: Option<HashSet<Key>>,
}

impl HeldResults {
    pub(super) fn any(&self) -> bool {
        self.opening || !self.formulas.is_empty()
    }

    /// The result to show at `k` in place of an error: the one it shows, if it is a single value.
    pub(super) fn result(&self, wb: &Workbook, k: Key) -> Option<Value> {
        if self.stale.as_ref()?.contains(&k) {
            return None;
        }
        let sheet = wb.sheet(k.0)?;
        let cell = sheet.cell(k.1)?;
        let one_cell = cell.formula.as_ref()?.array.is_none_or(|r| r.start == r.end) && !sheet.spill_ranges.contains_key(&k.1);
        if !one_cell || !matches!(cell.value, Value::Number(_) | Value::Text(_) | Value::Bool(_)) {
            return None;
        }
        (self.opening || self.formulas.contains(&signature(wb, k)?)).then(|| cell.value.clone())
    }

    /// After a pass, before its results are written: the formulas at `keys` kept their results.
    pub(super) fn keep(&mut self, wb: &Workbook, keys: &[Key]) {
        if self.opening {
            self.formulas.extend(keys.iter().filter_map(|&k| signature(wb, k)));
        }
    }
}

/// The formula at `k` without its references, and the result it shows.
fn signature(wb: &Workbook, k: Key) -> Option<u64> {
    let cell = wb.sheet(k.0)?.cell(k.1)?;
    let mut hash = FxHasher::default();
    match &cell.value {
        Value::Number(n) => n.to_bits().hash(&mut hash),
        Value::Text(t) => t.hash(&mut hash),
        Value::Bool(b) => b.hash(&mut hash),
        _ => return None,
    }
    cell.formula.as_ref()?.with_expr(|e| {
        e.walk(&mut |e| {
            std::mem::discriminant(e).hash(&mut hash);
            match e {
                Expr::Number(n) => n.to_bits().hash(&mut hash),
                Expr::Text(t) => t.hash(&mut hash),
                Expr::Bool(b) => b.hash(&mut hash),
                Expr::Name(n) | Expr::Call(n, _) => n.hash(&mut hash),
                Expr::Unary(op, _) => std::mem::discriminant(op).hash(&mut hash),
                Expr::Binary(op, ..) => std::mem::discriminant(op).hash(&mut hash),
                _ => {}
            }
        });
    })?;
    Some(hash.finish())
}

/// Whether the formula at `k`, or a name it uses, calls a function Excel calculates every time.
/// `names` holds the answers for the names met so far.
pub(super) fn is_volatile(wb: &Workbook, k: Key, names: &mut VolatileNames) -> bool {
    let formula = wb.sheet(k.0).and_then(|s| s.cell(k.1)).and_then(|c| c.formula.as_ref());
    formula.and_then(|f| f.with_expr(|e| calls_volatile(wb, k.0, e, 0, names))) == Some(true)
}

fn calls_volatile(wb: &Workbook, sheet: usize, expr: &Expr, depth: usize, names: &mut VolatileNames) -> bool {
    let mut found = false;
    expr.walk(&mut |e| match e {
        _ if found => {}
        Expr::Call(name, _) if crate::eval::special::is_volatile_call(name) => found = true,
        Expr::Name(name) | Expr::Call(name, _) if depth < NAME_DEPTH => {
            let key = (sheet, name.clone());
            found = names.get(&key).copied().unwrap_or_else(|| {
                let definition = wb.parsed_name_reference(sheet, name).and_then(|(_, _, definition)| definition);
                let parsed = definition.and_then(|d| gridcraft_formula::parse(&d.formula).ok());
                let volatile = parsed.is_some_and(|e| calls_volatile(wb, sheet, &e, depth + 1, names));
                names.insert(key, volatile);
                volatile
            });
        }
        _ => {}
    });
    found
}
