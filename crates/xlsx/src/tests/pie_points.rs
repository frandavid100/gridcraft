//! The colours points have of their own and what a pie's labels show, read and written.

use gridcraft_model::{Anchor, Chart, ChartKind, Color, LegendPos, PieLabels, Series, Sheet, Workbook};
use std::sync::Arc;

use crate::{read_xlsx, write_xlsx};

fn book(kind: ChartKind, labels: PieLabels) -> Workbook {
    let mut wb = Workbook::default();
    let mut s = Sheet::new("Data");
    s.charts.push(Chart {
        id: 1,
        kind,
        anchor: Anchor { width: 480.0, height: 300.0, ..Anchor::default() },
        title: None,
        series: vec![Series {
            point_colors: vec![(0, Color::Rgb(0x00C0_0000)), (2, Color::Rgb(0x0070_AD47))],
            categories: Some("Data!$A$2:$A$4".into()),
            values: "Data!$B$2:$B$4".into(),
            ..Default::default()
        }],
        legend: LegendPos::Bottom,
        data_labels: false,
        data_table: None,
        gridlines: false,
        style: 2,
        hole_size: 75,
        first_slice_angle: 0,
        pie_labels: labels,
        x_title: None,
        y_title: None,
        source: None,
        by_rows: false,
        pivot: None,
    });
    wb.sheets.push(Arc::new(s));
    wb
}

#[test]
fn point_colors_and_pie_labels_round_trip() {
    let both = PieLabels { percent: Some("0.0%".into()), category: true };
    let percent = PieLabels { percent: Some(PieLabels::PERCENT.into()), category: false };
    for (kind, labels) in [
        (ChartKind::Pie, both),
        (ChartKind::Doughnut, percent),
        (ChartKind::Pie, PieLabels::default()),
        (ChartKind::ColumnClustered, PieLabels::default()),
    ] {
        let wb = book(kind, labels.clone());
        let made = wb.sheets.last().unwrap().charts[0].clone();
        let (mut back, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
        let i = back.sheets.iter().position(|s| s.name == "Data").unwrap();
        // Written from the model again, not from the kept part.
        back.sheet_mut(i).unwrap().preserved = None;
        let (back, _) = read_xlsx(&write_xlsx(&back).unwrap()).unwrap();
        let read = &back.sheet(i).unwrap().charts[0];
        assert_eq!((read.kind, &read.pie_labels, read.data_labels), (kind, &labels, false));
        assert_eq!(read.series[0].point_colors, made.series[0].point_colors, "{kind:?}");
    }
}

#[test]
fn a_series_own_labels_come_before_its_groups() {
    let xml = |ser: &str| {
        format!(
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"><c:chart><c:plotArea><c:pieChart><c:ser><c:idx val="0"/><c:order val="0"/>{ser}<c:val><c:numRef><c:f>Data!$B$2:$B$4</c:f></c:numRef></c:val></c:ser><c:dLbls><c:showVal val="0"/><c:showPercent val="1"/></c:dLbls></c:pieChart></c:plotArea></c:chart></c:chartSpace>"#
        )
    };
    let read = |ser: &str| crate::chart::read_chart(&crate::xml::parse(xml(ser).as_bytes()).unwrap()).unwrap().0.pie_labels;
    assert_eq!(read("").percent.as_deref(), Some("0%"));
    assert_eq!(read(r#"<c:dLbls><c:showPercent val="0"/><c:showCatName val="1"/></c:dLbls>"#), PieLabels { percent: None, category: true });
}
