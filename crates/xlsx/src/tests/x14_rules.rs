//! Conditional formats of the Excel 2010 extension.

use gridcraft_model::{CfRule, Color, Fill, Workbook};

use crate::{read_xlsx, write_xlsx};

/// A sheet with `rules`: `(sqref, x14:cfRule elements)`.
fn sheet(rules: &[(&str, &str)]) -> Vec<u8> {
    let blocks: String = rules
        .iter()
        .map(|(sqref, rules)| {
            format!(
                "<x14:conditionalFormatting xmlns:xm=\"http://schemas.microsoft.com/office/excel/2006/main\">{rules}<xm:sqref>{sqref}</xm:sqref></x14:conditionalFormatting>"
            )
        })
        .collect();
    let body = format!(
        "<sheetData/><extLst><ext uri=\"{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}\" xmlns:x14=\"http://schemas.microsoft.com/office/spreadsheetml/2009/9/main\"><x14:conditionalFormattings>{blocks}</x14:conditionalFormattings></ext></extLst>"
    );
    super::minimal(&body, &[], "", "")
}

fn rules(wb: &Workbook) -> Vec<CfRule> {
    let mut rules = wb.sheet(0).unwrap().cond_formats.clone();
    rules.sort_by_key(|r| r.priority);
    rules.into_iter().map(|r| r.rule).collect()
}

/// Reads `bytes`, saves and reads again: the rules are the same.
fn both_ways(bytes: &[u8]) -> Vec<CfRule> {
    let (wb, rep) = read_xlsx(bytes).unwrap();
    assert!(!rep.warnings.iter().any(|w| w.contains("conditional")), "{:?}", rep.warnings);
    let saved = write_xlsx(&wb).unwrap();
    let (back, rep) = read_xlsx(&saved).unwrap();
    assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
    assert_eq!(rules(&wb), rules(&back));
    rules(&wb)
}

/// Excel keeps here the text rules whose text is in a cell and those that look at another sheet.
#[test]
fn text_rules_are_read_as_their_formula() {
    let dxf = r#"<x14:dxf><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></x14:dxf>"#;
    let rule = |ty: &str, priority: u32, formulas: &str| {
        format!(r#"<x14:cfRule type="{ty}" priority="{priority}" operator="{ty}" id="{{0-{priority}}}">{formulas}{dxf}</x14:cfRule>"#)
    };
    let contains = rule("containsText", 1, "<xm:f>NOT(ISERROR(SEARCH($A$4,A4)))</xm:f><xm:f>$A$4</xm:f>");
    let ends = rule("endsWith", 2, r#"<xm:f>RIGHT(Other!G3,LEN("-"))="-"</xm:f><xm:f>"-"</xm:f>"#);
    let got = both_ways(&sheet(&[("A4:A9", &contains), ("G3 G5", &ends)]));
    let formulas: Vec<&str> = got
        .iter()
        .map(|r| match r {
            CfRule::Expression { formula, style } => {
                assert_eq!(style.fill, Fill::solid(Color::Rgb(0xFF0000)));
                formula.as_str()
            }
            r => panic!("{r:?}"),
        })
        .collect();
    assert_eq!(formulas, ["NOT(ISERROR(SEARCH($A$4,A4)))", "RIGHT(Other!G3,LEN(\"-\"))=\"-\""]);
}
