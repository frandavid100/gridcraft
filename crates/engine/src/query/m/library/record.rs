//! `Record.*` and `Error.Record`.

use std::rc::Rc;

use super::super::eval::Ev;
use super::super::value::{MError, MRecord, MResult, MTable, MValue};
use super::{Args, cant};
use crate::query::MAX_ROWS;

pub fn call(ev: &mut Ev<'_, '_>, name: &str, a: &Args<'_>) -> MResult<Option<MValue>> {
    let r = match name {
        "Record.Field" => {
            let r = a.record(0)?;
            let n = a.text(1)?;
            ev.field(&MValue::Record(r), &n, false)?
        }
        "Record.FieldNames" => MValue::list(a.record(0)?.names.iter().map(|n| MValue::Text(n.clone())).collect()),
        "Record.FieldValues" => MValue::list(a.record(0)?.values.clone()),
        "Record.ToTable" => {
            let r = a.record(0)?;
            // A field becomes a row. Refuse oversized input before allocating output rows.
            if r.names.len() > MAX_ROWS {
                return Err(MError::expr(format!("A table can hold at most {MAX_ROWS} rows here.")));
            }
            if r.names.len() != r.values.len() {
                return Err(MError::expr("The record has inconsistent field names and values."));
            }
            ev.tick(r.names.len() as u64)?;
            let mut table = MTable::new(vec!["Name".into(), "Value".into()]);
            for (name, value) in r.names.iter().zip(&r.values) {
                // Copy the value, including held errors and deferred sources, without forcing it.
                table.push(vec![MValue::Text(name.clone()), value.clone()])?;
            }
            MValue::table(table)
        }
        "Record.HasFields" => {
            let r = a.record(0)?;
            MValue::Logical(super::names_of(a.at(1))?.iter().all(|n| r.get(n).is_some()))
        }
        "Record.AddField" => {
            let (r, n) = (a.record(0)?, a.text(1)?);
            if r.get(&n).is_some() {
                return Err(MError::expr(format!("The field '{n}' already exists in the record.")));
            }
            let mut r = pairs(&r);
            // A delayed value is given as a function without arguments.
            let v = if a.logical(3)? == Some(true) { ev.call(a.at(2), vec![])? } else { a.at(2).clone() };
            r.push((n, v));
            MValue::record(MRecord::new(r))
        }
        "Record.FromList" => {
            let l = a.list(0)?;
            let names: Vec<Rc<str>> = match a.at(1) {
                MValue::Type(t) => t.fields.iter().map(|(n, _)| n.clone()).collect(),
                _ => a.names(1)?,
            };
            if names.len() != l.len() {
                return Err(MError::expr("The number of fields and of values don't match."));
            }
            unique(&names)?;
            MValue::record(MRecord { names: names.into(), values: l.to_vec() })
        }
        "Record.RemoveFields" => {
            let (r, gone) = (a.record(0)?, a.names(1)?);
            for n in &gone {
                if r.get(n).is_none() && a.int(2, 0)? == 0 {
                    return Err(missing(n));
                }
            }
            MValue::record(MRecord::new(pairs(&r).into_iter().filter(|(n, _)| !gone.contains(n)).collect()))
        }
        "Record.SelectFields" => {
            let r = a.record(0)?;
            MValue::record(MRecord::new(pick(&r, &a.names(1)?, a.int(2, 0)?)?))
        }
        "Record.ReorderFields" => {
            // The fields named take, in the new order, the places they had.
            let (r, wanted) = (a.record(0)?, a.names(1)?);
            let mut named = pick(&r, &wanted, a.int(2, 0)?)?.into_iter();
            let mut out = Vec::with_capacity(r.names.len());
            for (n, v) in pairs(&r) {
                if wanted.contains(&n) { out.extend(named.next()) } else { out.push((n, v)) }
            }
            out.extend(named);
            MValue::record(MRecord::new(out))
        }
        "Record.RenameFields" => {
            let r = a.record(0)?;
            let mut names = r.names.to_vec();
            for (old, new) in operations(a.at(1))? {
                let MValue::Text(new) = new else { return Err(cant(&new, "Text")) };
                match (r.index(&old).and_then(|i| names.get_mut(i)), a.int(2, 0)?) {
                    (Some(n), _) => *n = new,
                    (None, 0) => return Err(missing(&old)),
                    (None, _) => {}
                }
            }
            unique(&names)?;
            MValue::record(MRecord { names: names.into(), values: r.values.clone() })
        }
        "Record.TransformFields" => {
            let mut r = pairs(&*a.record(0)?);
            for (name, f) in operations(a.at(1))? {
                match (r.iter_mut().find(|(n, _)| *n == name), a.int(2, 0)?) {
                    (Some((_, v)), _) => {
                        let old = ev.force(v.clone());
                        *v = super::table::held(old.and_then(|v| ev.call1(&f, v)))?;
                    }
                    (None, 0) => return Err(missing(&name)),
                    (None, 1) => {}
                    (None, _) => r.push((name, ev.call1(&f, MValue::Null)?)),
                }
            }
            MValue::record(MRecord::new(r))
        }
        "Error.Record" => MValue::record(MRecord::new(vec![
            ("Reason".into(), a.at(0).clone()),
            ("Message".into(), a.at(1).clone()),
            ("Detail".into(), a.at(2).clone()),
        ])),
        _ => return Ok(None),
    };
    Ok(Some(r))
}

fn pairs(r: &MRecord) -> Vec<(Rc<str>, MValue)> {
    r.names.iter().cloned().zip(r.values.iter().cloned()).collect()
}

fn missing(name: &str) -> MError {
    MError::expr(format!("The field '{name}' of the record wasn't found."))
}

fn unique(names: &[Rc<str>]) -> MResult<()> {
    let mut seen = std::collections::HashSet::new();
    match names.iter().find(|n| !seen.insert((*n).clone())) {
        Some(n) => Err(MError::expr(format!("The field '{n}' already exists in the record."))),
        None => Ok(()),
    }
}

/// The fields `names` of a record; one it lacks is an error, left out, or null (`MissingField`).
fn pick(r: &MRecord, names: &[Rc<str>], when_missing: i64) -> MResult<Vec<(Rc<str>, MValue)>> {
    unique(names)?;
    let mut out = Vec::with_capacity(names.len());
    for n in names {
        match (r.get(n), when_missing) {
            (Some(v), _) => out.push((n.clone(), v.clone())),
            (None, 0) => return Err(missing(n)),
            (None, 1) => {}
            (None, _) => out.push((n.clone(), MValue::Null)),
        }
    }
    Ok(out)
}

/// `{name, x}` or a list of them.
fn operations(v: &MValue) -> MResult<Vec<(Rc<str>, MValue)>> {
    let one = |v: &MValue| match v {
        MValue::List(l) => match l.as_slice() {
            [MValue::Text(n), x] => Ok((n.clone(), x.clone())),
            _ => Err(cant(v, "List")),
        },
        _ => Err(cant(v, "List")),
    };
    match v {
        MValue::List(l) if matches!(l.first(), Some(MValue::Text(_))) => Ok(vec![one(v)?]),
        MValue::List(l) => l.iter().map(one).collect(),
        other => Err(cant(other, "List")),
    }
}
