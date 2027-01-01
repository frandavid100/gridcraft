//! Edits of charts read from a file: what each one changes in their XML, and nothing else.

use craft_xml::{El, Local};
use gridcraft_model::{Chart, ChartKind, Color, ErrorAmount, ErrorBars, ErrorSides, LegendPos, Trendline, Workbook};

const NS: &str =
    r#"xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;

fn series(i: usize, name: &str, more: &str) -> String {
    format!(
        r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/><c:tx><c:v>{name}</c:v></c:tx><c:spPr><a:solidFill><a:srgbClr val="4472C4"/></a:solidFill></c:spPr><c:invertIfNegative val="0"/><c:dLbls><c:spPr/><c:txPr><a:bodyPr/><a:p><a:pPr><a:defRPr sz="900"/></a:pPr></a:p></c:txPr><c:dLblPos val="inEnd"/><c:showLegendKey val="0"/><c:showVal val="1"/><c:showCatName val="0"/><c:showSerName val="0"/><c:showPercent val="0"/><c:showBubbleSize val="0"/></c:dLbls>{more}<c:val><c:numRef><c:f>S!$B${}:$F${}</c:f><c:numCache><c:formatCode>0.00%</c:formatCode><c:ptCount val="1"/><c:pt idx="0"><c:v>1</c:v></c:pt></c:numCache></c:numRef></c:val></c:ser>"#,
        i + 1,
        i + 1
    )
}

/// Columns with nearly all that the model doesn't hold.
fn chart() -> String {
    let bars = r#"<c:errBars><c:errBarType val="both"/><c:errValType val="stdErr"/><c:noEndCap val="1"/></c:errBars>"#;
    let title = |text: &str, rot: &str| {
        format!(
            r#"<c:title><c:tx><c:rich><a:bodyPr{rot}/><a:p><a:pPr><a:defRPr sz="1100" i="1"/></a:pPr><a:r><a:rPr lang="es-ES" sz="1100" i="1"/><a:t>{text}</a:t></a:r></a:p></c:rich></c:tx><c:layout><c:manualLayout><c:xMode val="edge"/><c:yMode val="edge"/><c:x val="0.1"/><c:y val="0.1"/></c:manualLayout></c:layout></c:title>"#
        )
    };
    format!(
        r#"<c:chartSpace {NS}><c:roundedCorners val="1"/><c:chart>{}<c:autoTitleDeleted val="0"/><c:plotArea><c:layout/><c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:varyColors val="0"/>{}{}{}<c:gapWidth val="42"/><c:overlap val="7"/><c:axId val="11"/><c:axId val="22"/></c:barChart><c:catAx><c:axId val="11"/><c:scaling><c:orientation val="maxMin"/></c:scaling><c:delete val="0"/><c:axPos val="b"/>{}<c:crossAx val="22"/></c:catAx><c:valAx><c:axId val="22"/><c:scaling><c:logBase val="10"/><c:orientation val="minMax"/><c:max val="500"/><c:min val="5"/></c:scaling><c:delete val="0"/><c:axPos val="l"/><c:majorGridlines><c:spPr><a:ln w="777"/></c:spPr></c:majorGridlines>{}<c:crossAx val="11"/><c:majorUnit val="25"/></c:valAx></c:plotArea><c:legend><c:legendPos val="r"/><c:legendEntry><c:idx val="2"/><c:delete val="1"/></c:legendEntry><c:layout/></c:legend><c:dispBlanksAs val="span"/></c:chart><c:txPr><a:bodyPr/><a:p><a:pPr><a:defRPr sz="1300"/></a:pPr></a:p></c:txPr></c:chartSpace>"#,
        title("Ventas", ""),
        series(0, "A", bars),
        series(1, "B", ""),
        series(2, "C", ""),
        title("Meses", ""),
        title("Euros", r#" rot="-5400000""#)
    )
}

fn read(xml: &str) -> Chart {
    crate::chart::read_chart(&crate::xml::parse(xml.as_bytes()).unwrap()).unwrap().0
}

/// The chart after `change`, read and as XML.
fn edited(xml: &str, change: impl Fn(&mut Chart)) -> (Chart, El) {
    let (mut wb, old) = (Workbook::new(), read(xml));
    wb.sheet_mut(0).unwrap().name = "S".into();
    let mut new = old.clone();
    change(&mut new);
    let data = crate::chart_edit::edited(xml.as_bytes(), &old, &new, &wb, 0).unwrap();
    (read(std::str::from_utf8(&data).unwrap()), craft_xml::parse(&data).unwrap())
}

fn count(e: &El, name: &str) -> usize {
    e.find_all(Local(name)).count()
}

/// What `name` says in each place it is.
fn all(e: &El, name: &str) -> Vec<String> {
    e.find_all(Local(name)).map(|e| e.attr("val").map_or_else(|| e.deep_text(), str::to_string)).collect()
}

#[test]
fn a_new_title_keeps_its_format_and_the_rest_of_the_chart() {
    let xml = chart();
    let (ch, e) = edited(&xml, |c| c.title = Some("Ventas & más\n2026".into()));
    assert_eq!(ch.title.as_deref(), Some("Ventas & más\n2026"));
    let expected = craft_xml::parse(xml.as_bytes()).unwrap();
    // All that isn't the title is as it was.
    let rest = |e: &El| {
        let mut e = e.clone();
        e.child_mut(Local("chart")).unwrap().children.remove(0);
        e.to_xml()
    };
    assert_eq!(rest(&e), rest(&expected));
    let title = e.path(&[Local("chart"), Local("title")]).unwrap();
    assert_eq!((count(title, "p"), count(title, "rPr"), count(title, "manualLayout")), (2, 2, 1));
    assert!(title.find_all(Local("rPr")).all(|r| r.attr("i") == Some("1")));
}

#[test]
fn each_edit_changes_only_its_part() {
    let xml = chart();
    let (ch, e) = edited(&xml, |c| {
        c.legend = LegendPos::Top;
        c.gridlines = false;
        c.y_title = Some("Dólares".into());
        c.series[1].color = Some(Color::Theme(5, -250));
        c.series[0].values = "S!$B$9:$F$9".into();
        c.series[2].trendlines.push(Trendline::default());
    });
    assert_eq!((ch.legend, ch.gridlines, ch.y_title.as_deref(), ch.x_title.as_deref()), (LegendPos::Top, false, Some("Dólares"), Some("Meses")));
    assert_eq!((ch.series[1].color, ch.series[0].values.as_str(), ch.series[2].trendlines.len()), (Some(Color::Theme(5, -250)), "S!$B$9:$F$9", 1));
    for (name, was) in
        [("gapWidth", "42"), ("overlap", "7"), ("max", "500"), ("min", "5"), ("majorUnit", "25"), ("dispBlanksAs", "span"), ("errValType", "stdErr")]
    {
        assert_eq!(all(&e, name), [was], "{name}");
    }
    assert_eq!(all(&e, "dLblPos"), ["inEnd"; 3]);
    assert_eq!(all(&e, "formatCode"), ["0.00%"; 3], "other cells keep the format of the values");
}

#[test]
fn error_bars_change_in_the_line_they_had() {
    let look = r#"<c:spPr><a:ln w="777"><a:solidFill><a:srgbClr val="112233"/></a:solidFill><a:headEnd type="oval"/></a:ln></c:spPr></c:errBars>"#;
    let xml = chart().replace("</c:errBars>", look);
    let (ch, e) = edited(&xml, |c| {
        assert_eq!((c.series[0].error_bars[0].caps, c.series[0].error_bars[0].color), (false, Some(Color::rgb(0x11, 0x22, 0x33))));
        c.series[0].error_bars[0].amount = ErrorAmount::Percentage(7.0);
        c.series[1].error_bars.push(ErrorBars { sides: ErrorSides::Minus, amount: ErrorAmount::Fixed(3.0), ..ErrorBars::default() });
    });
    assert_eq!((&ch.series[0].error_bars[0].amount, ch.series[0].error_bars[0].caps), (&ErrorAmount::Percentage(7.0), false));
    assert_eq!((ch.series[1].error_bars.len(), ch.series[2].error_bars.len()), (1, 0));
    assert_eq!(
        (all(&e, "errBarType"), all(&e, "errValType")),
        (vec!["both".into(), "minus".into()], vec!["percentage".into(), "fixedVal".to_string()])
    );
    assert_eq!((count(&e, "headEnd"), count(&e, "errDir"), all(&e, "gapWidth")), (1, 0, vec!["42".to_string()]));
    let (ch, e) = edited(&xml, |c| c.series[0].error_bars.clear());
    assert_eq!((ch.series[0].error_bars.len(), count(&e, "errBars"), all(&e, "gapWidth")), (0, 0, vec!["42".to_string()]));
}

#[test]
fn series_come_and_go_with_what_is_theirs() {
    let xml = chart();
    let (ch, e) = edited(&xml, |c| {
        c.series.remove(1);
    });
    assert_eq!(ch.series.iter().map(|s| s.name.as_deref().unwrap()).collect::<Vec<_>>(), ["A", "C"]);
    assert_eq!((count(&e, "errBars"), all(&e, "gapWidth")), (1, vec!["42".to_string()]));
    // The entry of the third series, which is now the second, is still taken out.
    assert_eq!(all(e.find(Local("legendEntry")).unwrap(), "idx"), ["1"]);
    let (ch, e) = edited(&xml, |c| {
        let mut new = c.series[0].clone();
        new.values = "S!$B$9:$F$9".into();
        new.color = None;
        c.series.push(new);
    });
    assert_eq!((ch.series.len(), count(&e, "errBars")), (4, 2), "the new one is a copy of the first, bars and all");
    let mut indexes: Vec<_> = e.find_all(Local("ser")).map(|s| s.child(Local("idx")).unwrap().attr("val").unwrap().to_string()).collect();
    indexes.dedup();
    assert_eq!(indexes.len(), 4);
}

#[test]
fn another_kind_keeps_the_axes_the_texts_and_the_error_bars() {
    let xml = chart();
    for kind in [ChartKind::BarStacked, ChartKind::LineMarkers, ChartKind::Area, ChartKind::ScatterLines] {
        let (ch, e) = edited(&xml, |c| {
            c.kind = kind;
            c.series.iter_mut().for_each(|s| s.kind = None);
        });
        assert_eq!(ch.kind, kind);
        assert_eq!((all(&e, "max"), all(&e, "min"), count(&e, "errBars")), (vec!["500".to_string()], vec!["5".to_string()], 1), "{kind:?}");
        assert!(count(&e, "dLblPos") == 0 && count(&e, "defRPr") >= 7, "{kind:?}");
        assert_eq!((ch.title.as_deref(), ch.y_title.as_deref()), (Some("Ventas"), Some("Euros")), "{kind:?}");
        // The axes of the group are the ones there are.
        let ids = |name: &str| e.find_all(Local(name)).filter(|a| a.local() == name).filter_map(|a| a.child(Local("axId"))).count();
        assert_eq!(ids("valAx") + ids("catAx"), 2, "{kind:?}");
    }
    let (ch, e) = edited(&xml, |c| {
        c.kind = ChartKind::Pie;
        c.series.iter_mut().for_each(|s| s.kind = None);
    });
    assert_eq!((ch.kind, count(&e, "valAx"), count(&e, "errBars")), (ChartKind::Pie, 0, 0));
}

#[test]
fn a_chart_with_other_prefixes_is_edited_too() {
    let xml = chart()
        .replace("<c:", "<")
        .replace("</c:", "</")
        .replace("xmlns:c=", "xmlns=")
        .replace("<a:", "<d:")
        .replace("</a:", "</d:")
        .replace("xmlns:a=", "xmlns:d=");
    let (ch, e) = edited(&xml, |c| {
        c.title = Some("Otro".into());
        c.series[0].color = Some(Color::rgb(1, 2, 3));
    });
    assert_eq!((ch.title.as_deref(), ch.series[0].color), (Some("Otro"), Some(Color::rgb(1, 2, 3))));
    assert!(e.find(Local("barChart")).is_some_and(|b| b.name == "barChart"));
    assert!(e.find(Local("solidFill")).is_some_and(|b| b.name == "d:solidFill"));
}

/// Lines and the scatter series Excel combines with them, on the same axes.
fn lines_and_scatter() -> String {
    let data = |name: &str, row: usize| {
        format!(
            r#"<c:{name}><c:numRef><c:f>S!$B${row}:$F${row}</c:f><c:numCache><c:formatCode>0.0</c:formatCode></c:numCache></c:numRef></c:{name}>"#
        )
    };
    chart()
        .replace(r#"<c:barChart><c:barDir val="col"/><c:grouping val="clustered"/>"#, r#"<c:lineChart><c:grouping val="standard"/>"#)
        .replace(r#"<c:gapWidth val="42"/><c:overlap val="7"/>"#, r#"<c:marker val="1"/>"#)
        .replace(r#"<c:invertIfNegative val="0"/>"#, "")
        .replace(r#"<c:dLblPos val="inEnd"/>"#, "")
        .replace("</c:barChart>", &format!(r#"</c:lineChart><c:scatterChart><c:scatterStyle val="lineMarker"/><c:varyColors val="0"/><c:ser><c:idx val="3"/><c:order val="3"/><c:tx><c:v>D</c:v></c:tx><c:spPr><a:ln w="25400"><a:noFill/></a:ln></c:spPr><c:marker><c:symbol val="circle"/><c:size val="13"/></c:marker>{}</c:ser><c:axId val="11"/><c:axId val="22"/></c:scatterChart>"#, data("yVal", 9)))
}

#[test]
fn a_scatter_series_among_lines_becomes_one_of_them() {
    let (ch, e) = edited(&lines_and_scatter(), |c| {
        assert_eq!(c.kind, ChartKind::Combo);
        c.kind = ChartKind::Line;
        c.series.iter_mut().for_each(|s| s.kind = None);
    });
    assert_eq!((ch.kind, ch.series_kinds()), (ChartKind::Line, vec![ChartKind::Line; 4]));
    assert_eq!((count(&e, "lineChart"), count(&e, "scatterChart"), count(&e, "yVal"), count(&e, "val")), (1, 0, 0, 4));
    assert_eq!(ch.series[3].values, "S!$B$9:$F$9");
    assert_eq!(count(&e, "noFill"), 0, "the line can be seen without its markers");
    for (name, was) in [("max", "500"), ("min", "5"), ("majorUnit", "25"), ("dispBlanksAs", "span")] {
        assert_eq!(all(&e, name), [was], "{name}");
    }
}

#[test]
fn scatter_series_stay_in_a_combination_chart() {
    let (ch, e) = edited(&lines_and_scatter(), |c| {
        c.series[0].color = Some(Color::rgb(1, 2, 3));
        let mut new = c.series[3].clone();
        new.values = "S!$B$12:$F$12".into();
        c.series.push(new);
    });
    assert_eq!(ch.series.len(), 5);
    assert_eq!((count(&e, "scatterChart"), count(&e, "lineChart")), (1, 1));
    let scatter = e.find(Local("scatterChart")).unwrap();
    assert_eq!((count(scatter, "val"), count(scatter, "ser"), count(scatter, "yVal")), (0, 2, 2));
}

/// The chart part of a saved book and the hidden names of its data, in order.
fn saved_chartex(wb: &Workbook) -> (String, Vec<String>) {
    let bytes = crate::write_xlsx(wb).unwrap();
    let mut pkg = crate::package::Package::open(&bytes).unwrap();
    let mut text = |name: &str| String::from_utf8(pkg.read(name).unwrap().unwrap()).unwrap();
    let book = text("xl/workbook.xml");
    let names = book.split("_xlchart.v1.").skip(1).map(|n| n.split(['>', '<']).nth(1).unwrap().to_string()).collect();
    (text("xl/charts/chartEx1.xml"), names)
}

#[test]
fn a_waterfall_keeps_its_xml() {
    let bytes = super::fixtures::chartex_with_scoped_names("_xlchart.v1.2");
    let (mut wb, _) = crate::read_xlsx(&bytes).unwrap();
    let (xml, names) = saved_chartex(&wb);
    assert_eq!(names, ["Data!$A$2:$A$5", "Data!$B$2:$B$5", "Data!$B$1"]);
    for kept in [r#"<cx:idx val="3"/>"#, r#"pos="outEnd""#, r#"uniqueId="{1}""#, "<cx:f>_xlchart.v1.1</cx:f>"] {
        assert!(xml.contains(kept), "{kept} in {xml}");
    }
    // The second save says the same.
    let (again, _) = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap();
    assert_eq!(saved_chartex(&again), (xml, names));

    let ch = &mut wb.sheet_mut(0).unwrap().charts[0];
    ch.title = Some("Puente".into());
    ch.legend = LegendPos::Left;
    ch.gridlines = false;
    ch.y_title = Some("Euros".into());
    ch.series[0].values = "Data!$B$3:$B$9".into();
    let new = ch.clone();
    let (xml, names) = saved_chartex(&wb);
    assert_eq!(names, ["Data!$A$2:$A$5", "Data!$B$3:$B$9", "Data!$B$1"]);
    for kept in [r#"<cx:idx val="3"/>"#, r#"pos="outEnd""#, r#"<cx:legend pos="l""#, "Puente", "Euros"] {
        assert!(xml.contains(kept), "{kept} in {xml}");
    }
    let (again, _) = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap();
    let got = &again.sheet(0).unwrap().charts[0];
    assert_eq!(
        (&got.title, got.legend, got.gridlines, &got.y_title, &got.series),
        (&new.title, new.legend, new.gridlines, &new.y_title, &new.series)
    );
}

#[test]
fn a_group_with_only_series_hidden_by_a_filter_stays() {
    let hidden = r#"<c:lineChart><c:grouping val="standard"/><c:axId val="11"/><c:axId val="22"/><c:extLst><c:ext uri="{02D57815-91ED-43cb-92C2-25804820EDAC}" xmlns:c15="http://schemas.microsoft.com/office/drawing/2012/chart"><c15:filteredLineSeries><c15:ser><c:idx val="9"/><c:order val="9"/></c15:ser></c15:filteredLineSeries></c:ext></c:extLst></c:lineChart></c:barChart>"#;
    let xml = chart().replace("</c:barChart>", &format!("</c:barChart>{}", hidden.replace("</c:barChart>", "")));
    let (ch, e) = edited(&xml, |c| c.series[0].trendlines.push(Trendline::default()));
    assert_eq!(ch.series[0].trendlines.len(), 1);
    assert_eq!((count(&e, "lineChart"), count(&e, "filteredLineSeries")), (1, 1));
    // Also when the others change and there is a group of its kind.
    let (_, e) = edited(&xml, |c| c.kind = ChartKind::Line);
    assert_eq!((count(&e, "lineChart"), count(&e, "filteredLineSeries")), (1, 1));
}
