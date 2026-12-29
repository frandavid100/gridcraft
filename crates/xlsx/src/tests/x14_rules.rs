//! Conditional formats of the Excel 2010 extension.

use gridcraft_model::{CfIcon, CfRule, CfValueKind, Color, DataBarAxis, DataBarDirection, DataBarLook, Fill, Workbook};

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

#[test]
fn icon_sets_of_ones_own_are_kept() {
    let own = r#"<x14:cfRule type="iconSet" priority="1" id="{1}"><x14:iconSet iconSet="3Triangles" showValue="0" custom="1"><x14:cfvo type="percent"><xm:f>0</xm:f></x14:cfvo><x14:cfvo type="num" gte="0"><xm:f>-100</xm:f></x14:cfvo><x14:cfvo type="num"><xm:f>$G$13</xm:f></x14:cfvo><x14:cfIcon iconSet="NoIcons" iconId="0"/><x14:cfIcon iconSet="4Arrows" iconId="2"/><x14:cfIcon iconSet="3Triangles" iconId="2"/></x14:iconSet></x14:cfRule>"#;
    let stars = r#"<x14:cfRule type="iconSet" priority="2" id="{2}"><x14:iconSet iconSet="3Stars"><x14:cfvo type="percent"><xm:f>0</xm:f></x14:cfvo><x14:cfvo type="percent"><xm:f>33</xm:f></x14:cfvo><x14:cfvo type="percent"><xm:f>67</xm:f></x14:cfvo></x14:iconSet></x14:cfRule>"#;
    let got = both_ways(&sheet(&[("J17:J21 J25", own), ("K1:K9", stars)]));
    let icon = |set: &str, index| CfIcon { set: set.into(), index };
    assert_eq!(
        got[0],
        CfRule::IconSet {
            set: "3Triangles".into(),
            thresholds: vec![CfValueKind::Percent(0.0), CfValueKind::Number(-100.0), CfValueKind::Formula("$G$13".into())],
            reverse: false,
            show_value: false,
            icons: vec![icon("NoIcons", 0), icon("4Arrows", 2), icon("3Triangles", 2)],
            above: vec![1],
        }
    );
    assert!(matches!(&got[1], CfRule::IconSet { set, icons, .. } if set == "3Stars" && icons.is_empty()), "{:?}", got[1]);
}

/// A data bar with its extension: `attrs` and `body` are those of the `x14:dataBar`.
fn data_bar(attrs: &str, body: &str) -> CfRule {
    let bytes = super::minimal(
        &format!(
            r#"<sheetData/><conditionalFormatting sqref="B1:B5"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar><extLst><ext uri="{{B025F937-C7B1-47D3-B67F-A62EFF666E3E}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:id>{{A}}</x14:id></ext></extLst></cfRule></conditionalFormatting><extLst><ext uri="{{78C0D931-6437-407d-A8EE-F0AAD7539E65}}" xmlns:x14="http://schemas.microsoft.com/office/spreadsheetml/2009/9/main"><x14:conditionalFormattings><x14:conditionalFormatting xmlns:xm="http://schemas.microsoft.com/office/excel/2006/main"><x14:cfRule type="dataBar" id="{{A}}"><x14:dataBar {attrs}>{body}</x14:dataBar></x14:cfRule><xm:sqref>B1:B5</xm:sqref></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#
        ),
        &[],
        "",
        "",
    );
    both_ways(&bytes).remove(0)
}

#[test]
fn data_bars_keep_what_excel_2010_added() {
    let rule = data_bar(
        r#"minLength="0" maxLength="100" border="1" negativeBarBorderColorSameAsPositive="0""#,
        r#"<x14:cfvo type="autoMin"/><x14:cfvo type="autoMax"/><x14:borderColor rgb="FF638EC6"/><x14:negativeFillColor rgb="FFFF0000"/><x14:negativeBorderColor rgb="FF800000"/><x14:axisColor rgb="FF000001"/>"#,
    );
    let CfRule::DataBar { gradient: true, look: Some(look), .. } = rule else { panic!("{rule:?}") };
    let expected = DataBarLook {
        min_length: 0,
        max_length: 100,
        border: Some(Color::Rgb(0x638EC6)),
        negative: Some(Color::Rgb(0xFF0000)),
        negative_border: Some(Color::Rgb(0x800000)),
        axis: DataBarAxis::Automatic,
        axis_color: Color::Rgb(1),
        direction: DataBarDirection::Context,
        auto_min: true,
        auto_max: true,
    };
    assert_eq!(*look, expected);
    let rule = data_bar(
        r#"gradient="0" direction="rightToLeft" axisPosition="middle" negativeBarColorSameAsPositive="1""#,
        r#"<x14:cfvo type="num"><xm:f>$K$6</xm:f></x14:cfvo><x14:cfvo type="max"/>"#,
    );
    let CfRule::DataBar { gradient: false, look: Some(look), .. } = rule else { panic!("{rule:?}") };
    let more = (look.min_length, look.max_length, look.border, look.negative, look.axis, look.direction, look.auto_min);
    assert_eq!(more, (10, 90, None, None, DataBarAxis::Middle, DataBarDirection::RightToLeft, false));
}
