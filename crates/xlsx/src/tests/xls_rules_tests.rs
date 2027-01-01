//! The conditional formats Excel 2007 adds to an `.xls`: what of them is read and saved.

use super::xls_more_tests::book;
use super::xls_tests::{cat, compound, rec, u16s};
use crate::{LeftOut, read_xls, read_xlsx, write_xlsx};
use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{CfOperator, CfRule, CfValueKind, Color, CondFormat};

const AREA: [u16; 4] = [1, 9, 1, 1];

fn head(id: u16) -> Vec<u8> {
    u16s(&[id, 1, 1, 9, 1, 1])
}

/// A CondFmt12 record over B2:B10 with `n` rules.
fn place(n: u16) -> Vec<u8> {
    rec(0x0879, &cat(&[&head(0x0879), &u16s(&[n, 2]), &u16s(&AREA), &u16s(&[1]), &u16s(&AREA)]))
}

/// A look with a solid fill and its colour, past what the palette has.
fn fill(kind: u16, tint: i16, value: u32) -> Vec<u8> {
    let look = cat(&[&0x2001_0000u32.to_le_bytes(), &u16s(&[0, 0, 45 << 7 | 64])]);
    let color = cat(&[&u16s(&[kind, tint as u16]), &value.to_le_bytes(), &[0; 8]]);
    cat(&[&look, &u16s(&[0, 0xFFFF, 0, 1, 5, 20]), &color])
}

fn rule(kind: [u8; 2], look: &[u8], formulas: [&[u8]; 2], stops: bool, priority: u16, body: &[u8]) -> Vec<u8> {
    let sizes = u16s(&[formulas[0].len() as u16, formulas[1].len() as u16]);
    let look = if look.is_empty() { vec![0; 6] } else { cat(&[&(look.len() as u32).to_le_bytes(), look]) };
    let end = cat(&[&u16s(&[0]), &[u8::from(stops) << 1], &u16s(&[priority, 0]), &[16], &[0; 16]]);
    rec(0x087A, &cat(&[&head(0x087A), &kind, &sizes, &look, formulas[0], formulas[1], &end, body]))
}

fn number(kind: u8, v: f64) -> Vec<u8> {
    cat(&[&[kind, 0, 0], &v.to_le_bytes()])
}

fn rgb(v: [u8; 3]) -> Vec<u8> {
    cat(&[&2u32.to_le_bytes(), &v, &[255], &0f64.to_le_bytes()])
}

fn rules() -> Vec<Vec<u8>> {
    // B2>5, as an offset from the first cell of the range.
    let more = [0x4C, 0, 0, 0, 0xC0, 0x1E, 5, 0, 0x0D];
    let scale = cat(&[&[0, 0, 0, 2, 2, 3], &[2, 0, 0], &[0; 8], &number(5, 90.0), &[0; 8], &[0; 8], &rgb([1, 2, 3]), &[0; 8], &rgb([4, 5, 6])]);
    let bar = cat(&[&[0, 0, 0, 0, 10, 90], &rgb([7, 8, 9]), &[2, 0, 0], &[3, 0, 0]]);
    let icon = |v: Vec<u8>, equal: u8| cat(&[&v, &[equal], &[0; 4]]);
    // The last one from a formula: 7.
    let icons = cat(&[&[0, 0, 0, 3, 3, 5], &icon(number(4, 0.0), 1), &icon(number(1, 3.0), 0), &icon(vec![7, 3, 0, 0x1E, 7, 0], 1)]);
    vec![
        rule([1, 1], &fill(2, 0, 0xFF03_02C1), [&[0x1E, 1, 0], &[0x1E, 4, 0]], true, 5, &[]),
        rule([2, 0], &fill(3, 16_384, 4), [&more, &[]], false, 4, &[]),
        rule([3, 0], &[], [&[], &[]], false, 3, &scale),
        rule([4, 0], &[], [&[], &[]], false, 2, &bar),
        rule([6, 0], &[], [&[], &[]], false, 1, &icons),
    ]
}

fn check(found: &[CondFormat]) {
    let at = |a: &str| CellRef::parse(a).unwrap();
    assert!(found.iter().all(|c| c.ranges == [RangeRef::new(at("B2"), at("B10"))]));
    let by = |priority: u32| found.iter().find(|c| c.priority == priority).unwrap();
    assert_eq!(found.iter().map(|c| c.stop_if_true).filter(|s| *s).count(), 1);
    let CfRule::CellIs { op: CfOperator::Between, a, b, style } = &by(5).rule else { panic!() };
    assert_eq!((a.as_str(), b.as_deref(), style.fill.fg), ("1", Some("4"), Color::Rgb(0xC10203)));
    assert!(by(5).stop_if_true);
    let CfRule::Expression { formula, style } = &by(4).rule else { panic!() };
    // A theme colour half way to white, in the colours of Excel 2007.
    assert_eq!((formula.as_str(), style.fill.fg), ("B2>5", Color::Rgb(0xA7C0DE)));
    let stops = vec![(CfValueKind::Min, Color::Rgb(0x010203)), (CfValueKind::Percentile(90.0), Color::Rgb(0x040506))];
    assert_eq!(by(3).rule, CfRule::ColorScale { stops });
    let CfRule::DataBar { min: CfValueKind::Min, max: CfValueKind::Max, color, show_value: false, .. } = &by(2).rule else { panic!() };
    assert_eq!(*color, Color::Rgb(0x070809));
    let CfRule::IconSet { set, thresholds, reverse: true, show_value: false, above, .. } = &by(1).rule else { panic!() };
    let seven = CfValueKind::Formula("7".into());
    assert_eq!(
        (set.as_str(), &thresholds[..], &above[..]),
        ("3TrafficLights1", &[CfValueKind::Percent(0.0), CfValueKind::Number(3.0), seven][..], &[1][..])
    );
}

#[test]
fn reads_the_rules_of_excel_2007_and_saves_them() {
    let body = cat(&[&place(5), &rules().concat()]);
    let (wb, report) = read_xls(&compound("Workbook", &book(&body))).unwrap();
    assert!(report.left_out.is_empty(), "{:?}", report.left_out);
    check(&wb.sheets[0].cond_formats);
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    check(&again.sheets[0].cond_formats);
}

/// A rule can also go among those of an older format, which another record names.
#[test]
fn joins_a_rule_to_the_older_format_it_goes_with() {
    let old = cat(&[&rec(0x01B0, &cat(&[&u16s(&[1, 7 << 1]), &u16s(&AREA), &u16s(&[1]), &u16s(&AREA)]))]);
    let less = cat(&[&[1, 6], &u16s(&[3, 0]), &0u32.to_le_bytes(), &u16s(&[0]), &[0x1E], &u16s(&[5])]);
    let older = cat(&[&head(0x087B), &0u32.to_le_bytes(), &u16s(&[7, 0]), &[6, 0], &u16s(&[2]), &[0, 0]]);
    let joined = cat(&[&head(0x087B), &1u32.to_le_bytes(), &u16s(&[7])]);
    let body = cat(&[&old, &rec(0x01B1, &less), &rec(0x087B, &older), &rec(0x087B, &joined), &rules()[4]]);
    let (wb, _) = read_xls(&compound("Workbook", &book(&body))).unwrap();
    let found = &wb.sheets[0].cond_formats;
    assert_eq!(found.iter().map(|c| c.priority).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(found[0].ranges, found[1].ranges);
    assert!(matches!(found[1].rule, CfRule::IconSet { .. }));
}

#[test]
fn counts_the_rules_it_cannot_read() {
    // Cut short, of a kind Excel writes otherwise, with no cells before it, and a name nobody defines.
    let whole = rules().remove(0);
    let cut = rec(0x087A, &whole[4..40]);
    let other = rule([5, 0], &[], [&[], &[]], false, 1, &[0; 16]);
    let lost = rule([2, 0], &[], [&[0x43, 9, 0, 0, 0], &[]], false, 1, &[]);
    let body = cat(&[&whole, &place(3), &cut, &other, &lost]);
    let (wb, report) = read_xls(&compound("Workbook", &book(&body))).unwrap();
    assert_eq!(report.left_out, [(LeftOut::ConditionalFormats, 4)].into());
    assert!(wb.sheets[0].cond_formats.is_empty());
    // Damage anywhere in a rule leaves a workbook that opens.
    for at in 0..whole.len() - 4 {
        let mut hurt = whole.clone();
        hurt[at + 4] ^= 0xFF;
        let _ = read_xls(&compound("Workbook", &book(&cat(&[&place(1), &hurt])))).unwrap();
    }
}
