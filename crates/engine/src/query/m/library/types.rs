//! `Type.*`, the metadata of values, and what describes a table: `Table.Schema`.

use std::rc::Rc;

use super::super::eval::Ev;
use super::super::value::{MRecord, MResult, MTable, MType, MValue};
use super::{Args, cant};

pub fn call(_ev: &mut Ev<'_, '_>, name: &str, a: &Args<'_>) -> MResult<Option<MValue>> {
    Ok(Some(match name {
        "Value.Type" => of(type_of(a.at(0))),
        // Metadata isn't kept: it documents a function or a parameter for the query editor.
        "Value.Metadata" => MValue::record(MRecord::new(vec![])),
        "Value.ReplaceMetadata" | "Value.RemoveMetadata" => a.at(0).clone(),
        "Type.Is" => MValue::Logical(is(&*ty(a, 0)?, &*ty(a, 1)?)),
        "Type.IsNullable" => {
            let t = ty(a, 0)?;
            MValue::Logical(t.nullable || matches!(t.kind, "any" | "null"))
        }
        "Type.NonNullable" => of(MType { nullable: false, ..(*ty(a, 0)?).clone() }),
        "Type.TableRow" => of(MType { kind: "record", fields: structured(a, "table")?.fields.clone(), ..MType::prim("record") }),
        "Type.TableColumn" => {
            let (t, name) = (structured(a, "table")?, a.text(1)?);
            let found = t.fields.iter().find(|(n, _)| *n == name);
            of(found.ok_or_else(|| cant(a.at(1), "Column"))?.1.clone())
        }
        "Type.RecordFields" => {
            let t = structured(a, "record")?;
            MValue::record(MRecord::new(
                t.fields
                    .iter()
                    .map(|(n, t)| {
                        let field = vec![("Type".into(), of(t.clone())), ("Optional".into(), MValue::Logical(false))];
                        (n.clone(), MValue::record(MRecord::new(field)))
                    })
                    .collect(),
            ))
        }
        "Type.ForRecord" => {
            let mut fields = Vec::new();
            for (n, v) in a.record(0)?.names.iter().zip(&a.record(0)?.values) {
                match v {
                    MValue::Record(r) => match r.get("Type") {
                        Some(MValue::Type(t)) => fields.push((n.clone(), (**t).clone())),
                        _ => return Err(cant(v, "Type")),
                    },
                    other => return Err(cant(other, "Record")),
                }
            }
            of(MType { fields, ..MType::prim("record") })
        }
        "Table.Schema" => schema(&*a.table(0)?)?,
        _ => return Ok(None),
    }))
}

fn of(t: MType) -> MValue {
    MValue::Type(Rc::new(t))
}

fn ty(a: &Args<'_>, i: usize) -> MResult<Rc<MType>> {
    match a.at(i) {
        MValue::Type(t) => Ok(t.clone()),
        other => Err(cant(other, "Type")),
    }
}

/// The first argument, a type of this kind.
fn structured(a: &Args<'_>, kind: &str) -> MResult<Rc<MType>> {
    let t = ty(a, 0)?;
    if t.kind == kind { Ok(t) } else { Err(cant(a.at(0), if kind == "table" { "table type" } else { "record type" })) }
}

pub fn type_of(v: &MValue) -> MType {
    match v {
        MValue::Error(_) | MValue::Lazy(_) => MType::prim("any"),
        MValue::Table(t) => {
            let fields = t.names.iter().cloned().zip(t.types.iter().map(|c| MType::of_col(*c))).collect();
            MType { fields, ..MType::prim("table") }
        }
        MValue::Record(r) => MType { fields: r.names.iter().map(|n| (n.clone(), MType::prim("any"))).collect(), ..MType::prim("record") },
        v => MType::prim(v.kind()),
    }
}

/// Whether a value of type `t` always has type `of`.
fn is(t: &MType, of: &MType) -> bool {
    let kind = t.kind == of.kind && (of.facet.is_none() || t.facet == of.facet);
    let null = of.nullable || matches!(of.kind, "null" | "any");
    let fields = of.fields.iter().all(|(n, f)| t.fields.iter().any(|(m, g)| m == n && is(g, f)));
    of.kind == "any"
        || (of.kind == "anynonnull" && !t.nullable && t.kind != "null")
        || t.kind == "none"
        || (t.kind == "null" && null)
        || (kind && fields && (null || !t.nullable))
}

/// One row per column; what isn't known of a column is null.
fn schema(t: &MTable) -> MResult<MValue> {
    const COLUMNS: [&str; 17] = [
        "Name",
        "Position",
        "TypeName",
        "Kind",
        "IsNullable",
        "NumericPrecisionBase",
        "NumericPrecision",
        "NumericScale",
        "DateTimePrecision",
        "MaxLength",
        "IsVariableLength",
        "NativeTypeName",
        "NativeDefaultExpression",
        "NativeExpression",
        "Description",
        "IsWritable",
        "FieldCaption",
    ];
    let mut out = MTable::new(COLUMNS.iter().map(|n| Rc::from(*n)).collect());
    for (i, (name, c)) in t.names.iter().zip(&t.types).enumerate() {
        let ty = MType::of_col(*c);
        let type_name = ty.facet.map_or_else(
            || {
                let mut k = ty.kind.to_string();
                k.get_mut(..1).map(str::make_ascii_uppercase);
                format!("{}.Type", k.replace("Datetime", "DateTime"))
            },
            str::to_string,
        );
        out.push(vec![MValue::Text(name.clone()), MValue::Number(i as f64), MValue::text(type_name), MValue::text(ty.kind), MValue::Logical(true)])?;
    }
    Ok(MValue::table(out))
}
