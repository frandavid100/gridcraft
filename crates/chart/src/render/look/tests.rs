use gridcraft_model::chart_look::{
    AxesLook, AxisLook, Blanks, BoxLook, ChartLook, Crossing, ErrorLook, GroupKind, GroupLook, LabelLook, LineLook, Paint, Place, SeriesLook,
    Stacking,
};

use super::*;
use crate::tests::chart;
use crate::{ApproxMeasure, ChartKind, ErrorAmount, ErrorBars, ErrorData, ErrorSides, LegendPos, SeriesData};

const RED: Rgba = [255, 0, 0, 255];
const BLUE: Rgba = [0, 0, 255, 255];
/// The plot of [`look`] in a chart of 200 by 100.
const PLOT: Bx = Bx { x: 20.0, y: 10.0, w: 160.0, h: 80.0 };

fn series(values: &[Option<f64>], color: Rgba) -> SeriesData {
    SeriesData { name: "S".into(), values: values.to_vec(), color, ..Default::default() }
}

fn group(kind: GroupKind, n: usize) -> GroupLook {
    GroupLook { kind, stacking: Stacking::None, axes: 0, gap: 1.0, overlap: 0.0, series: (0..n).collect(), vary: false }
}

/// A bare look: its plot in its place, values from 0 to 10 and no axes in sight.
fn look(group: GroupLook) -> ChartLook {
    let hidden = AxisLook { deleted: true, ..Default::default() };
    ChartLook {
        area: BoxLook { fill: Paint::None, line: LineLook { paint: Paint::None, ..Default::default() } },
        plot_place: Some(Place { x: 0.1, y: 0.1, w: Some(0.8), h: Some(0.8), inner: true }),
        series: vec![SeriesLook::default(); group.series.len()],
        axes: vec![AxesLook { cat: hidden.clone(), val: AxisLook { min: Some(0.0), max: Some(10.0), major: Some(5.0), ..hidden } }],
        groups: vec![group],
        ..Default::default()
    }
}

fn draw(look: &ChartLook, series: Vec<SeriesData>) -> Vec<Prim> {
    let bare = Chart { title: Some(String::new()), legend: LegendPos::None, ..chart(ChartKind::ColumnClustered) };
    let data = ChartData { categories: vec!["a".into(), "b".into()], series, ..Default::default() };
    render_look(&bare, &data, look, &LookData::default(), (200.0, 100.0), &ApproxMeasure)
}

fn rects(prims: &[Prim]) -> Vec<[f32; 4]> {
    prims.iter().filter_map(|p| if let Prim::Rect { x, y, w, h, .. } = p { Some([*x, *y, *w, *h].map(f32::round)) } else { None }).collect()
}

fn lines(prims: &[Prim]) -> Vec<Vec<[f32; 2]>> {
    prims.iter().filter_map(|p| if let Prim::Line { pts, .. } = p { Some(pts.iter().map(|p| p.map(f32::round)).collect()) } else { None }).collect()
}

#[test]
fn columns_fill_their_place_and_bars_run_along() {
    // Two columns and a space as wide as one of them in each half of the plot.
    let two = || vec![series(&[Some(10.0), Some(5.0)], RED), series(&[Some(5.0), Some(0.0)], BLUE)];
    let columns = rects(&draw(&look(group(GroupKind::Column, 2)), two()));
    assert_eq!(columns, [[33.0, 10.0, 27.0, 80.0], [113.0, 50.0, 27.0, 40.0], [60.0, 50.0, 27.0, 40.0]]);
    let bars = rects(&draw(&look(group(GroupKind::Bar, 2)), two()));
    assert_eq!(bars[0], [20.0, 70.0, 160.0, 13.0], "the first category is the one at the bottom");
    // The other way round, the first one goes on top.
    let mut turned = look(group(GroupKind::Bar, 2));
    turned.axes[0].cat.reversed = true;
    assert_eq!(rects(&draw(&turned, two()))[0], [20.0, 17.0, 160.0, 13.0]);
}

#[test]
fn piles_grow_both_ways_from_zero() {
    let mut l = look(GroupLook { stacking: Stacking::Stacked, overlap: 1.0, ..group(GroupKind::Column, 3) });
    l.axes[0].val.min = Some(-10.0);
    let piled = draw(&l, vec![series(&[Some(5.0)], RED), series(&[Some(-5.0)], BLUE), series(&[Some(5.0)], RED)]);
    let ys: Vec<[f32; 2]> = rects(&piled).iter().map(|r| [r[1], r[3]]).collect();
    assert_eq!(ys, [[30.0, 20.0], [50.0, 20.0], [10.0, 20.0]]);
}

#[test]
fn missing_values_break_the_line_as_the_file_says() {
    let gap = || vec![series(&[Some(0.0), None, Some(10.0), Some(10.0)], RED)];
    let mut l = look(group(GroupKind::Line, 1));
    l.axes[0].val.mid_category = true;
    assert_eq!(lines(&draw(&l, gap())), [vec![[127.0, 10.0], [180.0, 10.0]]]);
    l.blanks = Blanks::Span;
    assert_eq!(lines(&draw(&l, gap())), [vec![[20.0, 90.0], [127.0, 10.0], [180.0, 10.0]]]);
    l.blanks = Blanks::Zero;
    assert_eq!(lines(&draw(&l, gap()))[0][1], [73.0, 90.0]);
}

#[test]
fn an_axis_stands_where_it_crosses_the_other_one() {
    let mut l = look(group(GroupKind::Column, 1));
    l.axes[0].val = AxisLook { deleted: false, crosses: Crossing::Max, ..l.axes[0].val.clone() };
    let prims = draw(&l, vec![series(&[Some(1.0), Some(2.0)], RED)]);
    assert!(lines(&prims).contains(&vec![[180.0, 90.0], [180.0, 10.0]]));
    let labels: Vec<(f32, &str)> =
        prims.iter().filter_map(|p| if let Prim::Text { x, text, .. } = p { Some((*x, text.as_str())) } else { None }).collect();
    assert_eq!(labels.iter().map(|l| l.1).collect::<Vec<_>>(), ["0", "5", "10"]);
    assert!(labels.iter().all(|l| l.0 > PLOT.right()));
}

#[test]
fn labels_and_error_bars_go_on_the_values() {
    let mut l = look(group(GroupKind::Column, 1));
    l.series[0].labels = Some(LabelLook { value: true, series: true, format: Some("0.0".into()), ..Default::default() });
    l.series[0].errors = vec![ErrorLook { across: false, line: LineLook::default() }];
    let spec = ErrorBars { sides: ErrorSides::Plus, amount: ErrorAmount::Percentage(50.0), ..Default::default() };
    let errors = vec![ErrorData { spec, color: RED, each: Default::default() }];
    let prims = draw(&l, vec![SeriesData { errors, ..series(&[Some(4.0)], RED) }]);
    assert!(prims.iter().any(|p| matches!(p, Prim::Text { text, .. } if text == "S, 4.0")));
    assert_eq!(lines(&prims), [vec![[100.0, 58.0], [100.0, 42.0]]]);
}

#[test]
fn a_chart_of_any_size_and_values_is_drawn() {
    for kind in [GroupKind::Column, GroupKind::Bar, GroupKind::Line, GroupKind::Area, GroupKind::Scatter, GroupKind::Bubble, GroupKind::Pie] {
        for values in [vec![], vec![None], vec![Some(0.0)], vec![Some(1e300), Some(-1e300)], vec![Some(f64::NAN), Some(3.0)]] {
            for stacking in [Stacking::None, Stacking::Percent] {
                let mut l = look(GroupLook { stacking, ..group(kind, 1) });
                l.axes = vec![AxesLook::default()];
                l.plot_place = None;
                let data = ChartData { series: vec![SeriesData { kind: ChartKind::Line, ..series(&values, RED) }], ..Default::default() };
                for size in [(1.0, 1.0), (30.0, 2000.0), (400.0, 300.0)] {
                    render_look(&chart(ChartKind::Line), &data, &l, &LookData::default(), size, &ApproxMeasure);
                }
            }
        }
    }
}

#[test]
fn dashes_follow_the_line_round_its_corners() {
    let mut ctx = Ctx { out: vec![], m: &ApproxMeasure };
    segment(&mut ctx, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], (RED, 1.0), &[4.0, 3.0]);
    assert_eq!(lines(&ctx.out), [vec![[0.0, 0.0], [4.0, 0.0]], vec![[7.0, 0.0], [10.0, 0.0], [10.0, 1.0]], vec![[10.0, 4.0], [10.0, 8.0]]]);
}

#[test]
fn radars_go_around_as_their_file_says() {
    let own = |kind| {
        let mut l = look(group(kind, 1));
        l.axes[0].val.grid = Some(LineLook { paint: Paint::Color(BLUE), ..Default::default() });
        l
    };
    let data = || vec![series(&[Some(10.0), Some(5.0), None, Some(5.0)], RED)];
    let red = |prims: &[Prim]| -> Vec<Vec<[f32; 2]>> {
        let of = |p: &Prim| if let Prim::Line { pts, color: RED, .. } = p { Some(pts.iter().map(|p| p.map(f32::round)).collect()) } else { None };
        prims.iter().filter_map(of).collect()
    };
    // Up, right, a missing value below, and left: the line is broken there and goes back to the top.
    let drawn = draw(&own(GroupKind::Radar), data());
    assert_eq!(red(&drawn), [vec![[100.0, 10.0], [120.0, 50.0]], vec![[80.0, 50.0], [100.0, 10.0]]]);
    assert_eq!(drawn.iter().filter(|p| matches!(p, Prim::Line { color: BLUE, .. })).count(), 2, "a ring for 5 and another for 10");
    let joined = ChartLook { blanks: Blanks::Span, ..own(GroupKind::Radar) };
    assert_eq!(red(&draw(&joined, data())), [vec![[100.0, 10.0], [120.0, 50.0], [80.0, 50.0], [100.0, 10.0]]]);
    let filled = draw(&own(GroupKind::RadarFilled), data());
    let area = filled.iter().find_map(|p| if let Prim::Polygon { pts, fill: RED, .. } = p { Some(pts.len()) } else { None });
    assert_eq!(area, Some(4), "a missing value is at the centre");
}
