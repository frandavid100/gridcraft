//! Reads how a chart looks from the part it came in, which is kept whole: the model holds only
//! what can be edited. A chart that has been edited is drawn, as it is saved, from that part with the
//! changes in it, or from the model when the part can't have them.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use gridcraft_model::chart_look::{
    AxesLook, AxisLook, Blanks, BoxLook, ChartLook, Crossing, DateUnit, ErrorAmount, ErrorLook, GroupKind, GroupLook, LabelLook, LabelPiece,
    LabelPlace, LabelSide, LegendLook, LineLook, MarkerLook, MarkerShape, Paint, Place, PointLook, Rgba, SeriesLook, Stacking, TextLook, Ticks,
    TitleLook,
};
use gridcraft_model::{Chart, Sheet, Theme, Workbook};

use crate::package::normalize;
use crate::xml::{El, parse};

const PX_PER_PT: f32 = 4.0 / 3.0;
const PX_PER_EMU: f64 = 1.0 / 9525.0;
/// Most charts remembered between paints.
const MAX_CACHED: usize = 512;

type Cached = HashMap<*const u8, (Weak<[u8]>, Theme, Option<Rc<ChartLook>>)>;

thread_local! {
    static LOOKS: RefCell<Cached> = RefCell::new(HashMap::new());
}

/// An edited chart, with the part it was read from, the theme and how it looks now.
type Edited = (Weak<[u8]>, Theme, Chart, Option<Rc<ChartLook>>);
/// Most edited charts remembered between paints.
const MAX_EDITED: usize = 64;

thread_local! {
    static EDITED: RefCell<VecDeque<Edited>> = const { RefCell::new(VecDeque::new()) };
}

/// How `chart`, one of `sheet`, looks in its file, with what was edited here. `None` for a chart
/// made here, and for the kinds that are only drawn from the model.
pub fn chart_look(wb: &Workbook, sheet: &Sheet, chart: &Chart) -> Option<Rc<ChartLook>> {
    let kept = sheet.preserved.as_deref()?.charts.iter().find(|k| k.id == chart.id)?;
    let data = &kept.parts.iter().find(|p| normalize(&p.name) == normalize(&kept.part))?.data;
    let now = crate::passthrough::unplaced(chart);
    let look = |data: &[u8]| parse(data).ok().and_then(|root| read(&root, chart.series.len(), &wb.theme)).map(Rc::new);
    if !crate::chart_edit::same_in_file(&now, &kept.chart) {
        let known = EDITED.with(|edited| {
            let of = |e: &&Edited| Weak::as_ptr(&e.0) == Arc::as_ptr(data) && e.0.strong_count() > 0 && e.1 == wb.theme && e.2 == now;
            edited.borrow().iter().find(of).map(|e| e.3.clone())
        });
        return known.unwrap_or_else(|| {
            let si = wb.sheets.iter().position(|s| std::ptr::eq(&raw const **s, sheet))?;
            let new = crate::chart_edit::edited(data, &kept.chart, &now, wb, si).and_then(|data| look(&data));
            EDITED.with(|edited| {
                let mut edited = edited.borrow_mut();
                edited.truncate(MAX_EDITED - 1);
                edited.push_front((Arc::downgrade(data), wb.theme.clone(), now, new.clone()));
            });
            new
        });
    }
    let key = Arc::as_ptr(data).cast::<u8>();
    LOOKS.with(|looks| {
        if let Some((alive, theme, look)) = looks.borrow().get(&key)
            && alive.strong_count() > 0
            && *theme == wb.theme
        {
            return look.clone();
        }
        let look = look(data);
        let mut looks = looks.borrow_mut();
        if looks.len() >= MAX_CACHED {
            looks.clear();
        }
        looks.insert(key, (Arc::downgrade(data), wb.theme.clone(), look.clone()));
        look
    })
}

struct Reader<'a> {
    theme: &'a Theme,
}

/// The look a chart part gives to its `count` series.
pub(crate) fn read(root: &El, count: usize, theme: &Theme) -> Option<ChartLook> {
    let r = Reader { theme };
    let chart = root.child("chart")?;
    let plot = chart.child("plotArea")?;
    // Charts of the first version with styles have bold titles.
    let base = root.child("txPr").map_or(TextLook::default(), |t| r.properties(t, TextLook::default()));
    let own_size = root.child("txPr").is_some_and(|t| first(t, "defRPr", 0).is_some_and(|p| p.attr("sz").is_some()));
    let title_size = if own_size { base.size * 1.2 } else { 18.0 * PX_PER_PT };
    let mut look = ChartLook {
        area: r.area(root.child("spPr")),
        plot: r.area(plot.child("spPr")),
        plot_place: place(plot),
        title: chart
            .child("title")
            .map(|t| r.title(t, TextLook { size: title_size, bold: true, ..base }))
            .unwrap_or_else(|| TitleLook { text: TextLook { size: title_size, bold: true, ..base }, ..TitleLook::default() }),
        blanks: match chart.child_val("dispBlanksAs") {
            Some("gap") => Blanks::Gap,
            Some("span") => Blanks::Span,
            _ => Blanks::Zero,
        },
        font: root
            .child("txPr")
            .and_then(|t| first(t, "latin", 0))
            .and_then(|f| f.attr("typeface"))
            .filter(|f| !f.starts_with('+'))
            .map(str::to_string),
        ..ChartLook::default()
    };
    if let Some(l) = chart.child("legend") {
        look.legend = LegendLook {
            text: l.child("txPr").map_or(base, |t| r.properties(t, base)),
            area: r.area(l.child("spPr")),
            place: place(l),
            overlay: l.child("overlay").is_some_and(|o| o.flag("val", true)),
            hidden: l
                .kids("legendEntry")
                .filter(|e| e.child("delete").is_some_and(|d| d.flag("val", true)))
                .filter_map(|e| e.child_val("idx")?.parse().ok())
                .collect(),
        };
    }
    let mut pairs: Vec<Vec<&str>> = vec![];
    let mut found: Vec<(&El, usize, SeriesLook)> = vec![];
    for g in plot.children.iter().filter(|g| g.name.ends_with("Chart") && g.child("ser").is_some()) {
        let kind = match (g.name.as_str(), g.child_val("barDir")) {
            ("barChart" | "bar3DChart", Some("bar")) => GroupKind::Bar,
            ("barChart" | "bar3DChart", _) => GroupKind::Column,
            ("lineChart" | "line3DChart", _) => GroupKind::Line,
            ("areaChart" | "area3DChart", _) => GroupKind::Area,
            ("scatterChart", _) => GroupKind::Scatter,
            ("bubbleChart", _) => GroupKind::Bubble,
            ("pieChart" | "pie3DChart", _) => GroupKind::Pie,
            ("doughnutChart", _) => GroupKind::Doughnut,
            _ => return None,
        };
        let ids: Vec<&str> = g.kids("axId").filter_map(|a| a.attr("val")).collect();
        let axes = pairs.iter().position(|p| *p == ids).unwrap_or(pairs.len());
        if axes == pairs.len() {
            pairs.push(ids);
        }
        let number = |name: &str| g.child_val(name).and_then(|v| v.trim_end_matches('%').parse::<f32>().ok()).filter(|v| v.is_finite());
        let at = look.groups.len();
        look.groups.push(GroupLook {
            kind,
            stacking: match g.child_val("grouping") {
                Some("stacked") => Stacking::Stacked,
                Some("percentStacked") => Stacking::Percent,
                _ => Stacking::None,
            },
            axes,
            gap: number("gapWidth").unwrap_or(150.0).clamp(0.0, 500.0) / 100.0,
            overlap: number("overlap").unwrap_or(0.0).clamp(-100.0, 100.0) / 100.0,
            series: vec![],
            vary: g.child("varyColors").is_some_and(|v| v.flag("val", true)),
        });
        for s in g.kids("ser") {
            found.push((s, at, r.series(g, s, kind, base)));
        }
    }
    // In the order of the chart's series.
    let order = |s: &El| s.child_val("order").and_then(|v| v.parse::<u32>().ok());
    if found.iter().all(|(s, _, _)| order(s).is_some()) {
        found.sort_by_key(|(s, _, _)| order(s));
    }
    if found.len() != count || found.is_empty() {
        return None;
    }
    for (i, (_, group, series)) in found.into_iter().enumerate() {
        look.groups.get_mut(group)?.series.push(i);
        look.series.push(series);
    }
    let axes: Vec<&El> = plot.children.iter().filter(|a| a.name.ends_with("Ax")).collect();
    for ids in &pairs {
        let own: Vec<&El> = ids.iter().filter_map(|id| axes.iter().copied().find(|a| a.child_val("axId") == Some(id))).collect();
        let values = |a: &&El| a.name == "valAx";
        // Of two value axes the first the group names is the one of the x values.
        let cat = own.iter().copied().find(|a| !values(a)).or_else(|| own.first().copied());
        let val = own.iter().copied().rfind(values);
        look.axes.push(AxesLook {
            cat: cat.map_or_else(AxisLook::default, |a| r.axis(a, base)),
            val: val.map_or_else(AxisLook::default, |a| r.axis(a, base)),
        });
    }
    Some(look)
}

impl Reader<'_> {
    fn color(&self, fill: &El) -> Option<Rgba> {
        let [r, g, b] = crate::drawing::dml_color(fill)?.resolve(self.theme)?;
        let alpha = fill.children.first().and_then(|c| c.child("alpha")).and_then(|a| a.attr_f64("val")).unwrap_or(100_000.0);
        Some([r, g, b, (alpha / 100_000.0 * 255.0).round().clamp(0.0, 255.0) as u8])
    }

    fn paint(&self, e: &El) -> Paint {
        if e.child("noFill").is_some() {
            return Paint::None;
        }
        if let Some(p) = e.child("pattFill") {
            // As much of each color as the pattern has.
            let color = |name: &str| p.child(name).and_then(|c| self.color(c));
            let (Some(front), Some(back)) = (color("fgClr").or(Some([0, 0, 0, 255])), color("bgClr").or(Some([255; 4]))) else { return Paint::Auto };
            let share = pattern_share(p.attr("prst").unwrap_or(""));
            let mix = |k: usize| (f32::from(front[k]) * share + f32::from(back[k]) * (1.0 - share)).round() as u8;
            return Paint::Color([mix(0), mix(1), mix(2), mix(3)]);
        }
        if let Some(stops) = e.path(&["gradFill", "gsLst"]) {
            let colors: Vec<Rgba> = stops.kids("gs").filter_map(|s| self.color(s)).collect();
            let mean = |k: usize| (colors.iter().map(|c| u32::from(c[k])).sum::<u32>() / colors.len().max(1) as u32) as u8;
            return if colors.is_empty() { Paint::Auto } else { Paint::Color([mean(0), mean(1), mean(2), mean(3)]) };
        }
        e.child("solidFill").and_then(|f| self.color(f)).map_or(Paint::Auto, Paint::Color)
    }

    fn line(&self, e: Option<&El>) -> LineLook {
        let Some(e) = e else { return LineLook::default() };
        LineLook {
            paint: self.paint(e),
            width: e.attr_f64("w").map(|w| (w * PX_PER_EMU).clamp(0.0, 200.0) as f32),
            dash: match e.child_val("prstDash") {
                Some("dot") => &[1.0, 3.0],
                Some("dash") => &[4.0, 3.0],
                Some("lgDash") => &[8.0, 3.0],
                Some("dashDot") => &[4.0, 3.0, 1.0, 3.0],
                Some("lgDashDot") => &[8.0, 3.0, 1.0, 3.0],
                Some("lgDashDotDot") => &[8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
                Some("sysDash") => &[3.0, 1.0],
                Some("sysDot") => &[1.0, 1.0],
                Some("sysDashDot") => &[3.0, 1.0, 1.0, 1.0],
                Some("sysDashDotDot") => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
                None if e.child("custDash").is_some() => &[4.0, 3.0],
                _ => &[],
            },
        }
    }

    fn area(&self, e: Option<&El>) -> BoxLook {
        e.map_or(BoxLook::default(), |e| BoxLook { fill: self.paint(e), line: self.line(e.child("ln")) })
    }

    /// The text properties of `e` (`txPr` or `rich`), those it leaves out as in `base`.
    fn properties(&self, e: &El, base: TextLook) -> TextLook {
        let mut look = base;
        if let Some(body) = e.child("bodyPr") {
            let turn = body.attr_f64("rot").map(|r| r / 60_000.0);
            look.turn = match body.attr("vert") {
                Some("vert") | Some("eaVert") => Some(90.0),
                Some("vert270") => Some(-90.0),
                // A thousand degrees is Excel's way to say that it chooses.
                _ => turn.filter(|t| t.abs() <= 90.0).map(|t| t as f32),
            };
        }
        if let Some(p) = e.child("p").and_then(|p| p.child("pPr")).and_then(|p| p.child("defRPr")) {
            look = self.run(p, look);
        }
        look
    }

    fn run(&self, p: &El, base: TextLook) -> TextLook {
        TextLook {
            size: p.attr_f64("sz").map_or(base.size, |s| (s / 100.0).clamp(1.0, 400.0) as f32 * PX_PER_PT),
            bold: p.attr_bool("b").unwrap_or(base.bold),
            color: p.child("solidFill").and_then(|f| self.color(f)).unwrap_or(base.color),
            turn: base.turn,
        }
    }

    fn title(&self, e: &El, base: TextLook) -> TitleLook {
        let mut text = e.child("txPr").map_or(base, |t| self.properties(t, base));
        if let Some(rich) = e.path(&["tx", "rich"]) {
            text = self.properties(rich, text);
            if let Some(run) = rich.kids("p").flat_map(|p| p.kids("r")).find_map(|r| r.child("rPr")) {
                text = self.run(run, text);
            }
        }
        TitleLook { text, area: self.area(e.child("spPr")), place: place(e), overlay: e.child("overlay").is_some_and(|o| o.flag("val", true)) }
    }

    fn axis(&self, e: &El, base: TextLook) -> AxisLook {
        let number = |e: Option<&El>, name: &str| e.and_then(|e| e.child_val(name)).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let scaling = e.child("scaling");
        let count = |name: &str| e.child_val(name).and_then(|v| v.parse::<usize>().ok()).filter(|v| *v > 0);
        let unit = |name: &str| match e.child_val(name) {
            Some("days") => Some(DateUnit::Days),
            Some("months") => Some(DateUnit::Months),
            Some("years") => Some(DateUnit::Years),
            _ => None,
        };
        let title = e.child("title").map(|t| {
            let words = crate::chart::rich_title(t).unwrap_or_default();
            (words, self.title(t, TextLook { bold: true, turn: None, ..base }))
        });
        AxisLook {
            deleted: e.child("delete").is_some_and(|d| d.flag("val", true)),
            reversed: scaling.and_then(|s| s.child_val("orientation")) == Some("maxMin"),
            min: number(scaling, "min"),
            max: number(scaling, "max"),
            major: number(Some(e), "majorUnit").filter(|v| *v > 0.0),
            log: number(scaling, "logBase").filter(|v| *v > 1.0),
            format: e.child("numFmt").filter(|f| !f.flag("sourceLinked", false)).and_then(|f| f.attr("formatCode")).map(str::to_string),
            labels: match e.child_val("tickLblPos") {
                Some("low") => LabelSide::Low,
                Some("high") => LabelSide::High,
                Some("none") => LabelSide::None,
                _ => LabelSide::Axis,
            },
            ticks: match e.child_val("majorTickMark") {
                Some("none") => Ticks::default(),
                Some("in") => Ticks { inside: true, outside: false },
                Some("out") => Ticks { inside: false, outside: true },
                _ => Ticks { inside: true, outside: true },
            },
            line: self.line(e.path(&["spPr", "ln"])),
            grid: e.child("majorGridlines").map(|g| self.line(g.path(&["spPr", "ln"]))),
            text: e.child("txPr").map_or(base, |t| self.properties(t, base)),
            title: title.filter(|(t, _)| !t.trim().is_empty()),
            crosses: match (number(Some(e), "crossesAt"), e.child_val("crosses")) {
                (Some(at), _) => Crossing::At(at),
                (_, Some("max")) => Crossing::Max,
                (_, Some("min")) => Crossing::Min,
                _ => Crossing::Zero,
            },
            mid_category: e.child_val("crossBetween") == Some("midCat"),
            label_skip: count("tickLblSkip"),
            tick_skip: count("tickMarkSkip"),
            unit: e.child("dispUnits").and_then(|d| {
                number(Some(d), "custUnit").or_else(|| {
                    Some(match d.child_val("builtInUnit")? {
                        "hundreds" => 1e2,
                        "thousands" => 1e3,
                        "tenThousands" => 1e4,
                        "hundredThousands" => 1e5,
                        "millions" => 1e6,
                        "tenMillions" => 1e7,
                        "hundredMillions" => 1e8,
                        "billions" => 1e9,
                        "trillions" => 1e12,
                        _ => return None,
                    })
                })
            }),
            dates: (e.name == "dateAx").then(|| unit("baseTimeUnit")),
            major_unit: unit("majorTimeUnit"),
        }
    }

    fn marker(&self, e: Option<&El>, index: usize) -> Option<MarkerLook> {
        const AUTO: [MarkerShape; 6] =
            [MarkerShape::Diamond, MarkerShape::Square, MarkerShape::Triangle, MarkerShape::Cross, MarkerShape::Star, MarkerShape::Circle];
        let shape = match e.and_then(|m| m.child_val("symbol")) {
            Some("none") => return None,
            Some("circle") => MarkerShape::Circle,
            Some("square") => MarkerShape::Square,
            Some("diamond") => MarkerShape::Diamond,
            Some("triangle") => MarkerShape::Triangle,
            Some("x") => MarkerShape::Cross,
            Some("plus") => MarkerShape::Plus,
            Some("star") => MarkerShape::Star,
            Some("dash" | "dot") => MarkerShape::Dash,
            _ => AUTO[index % AUTO.len()],
        };
        let size = e.and_then(|m| m.child_val("size")).and_then(|v| v.parse::<f32>().ok()).unwrap_or(5.0).clamp(2.0, 72.0) * PX_PER_PT;
        Some(MarkerLook { shape, size, area: self.area(e.and_then(|m| m.child("spPr"))) })
    }

    fn series(&self, group: &El, s: &El, kind: GroupKind, base: TextLook) -> SeriesLook {
        let index = s.child_val("idx").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
        let marked = match kind {
            GroupKind::Line => group.child("marker").is_some_and(|m| m.flag("val", true)) || s.child("marker").is_some(),
            GroupKind::Scatter => true,
            _ => false,
        };
        let labels = s.child("dLbls").or_else(|| group.child("dLbls"));
        let of = |e: &El, base: Option<&LabelLook>| self.labels(e, base, TextLook { turn: None, ..self::text_of(base) });
        let whole = labels.map(|l| of(l, Some(&LabelLook { text: base, ..LabelLook::default() })));
        let point_labels = labels
            .into_iter()
            .flat_map(|l| l.kids("dLbl"))
            .filter_map(|l| {
                let at = l.child_val("idx")?.parse().ok()?;
                let deleted = l.child("delete").is_some_and(|d| d.flag("val", true));
                Some((at, if deleted { None } else { shown(of(l, whole.as_ref())) }))
            })
            .collect();
        // The line of a 3-D chart is a ribbon: its fill is what is seen, and `ln` its edge.
        let area = |e: Option<&El>| {
            let area = self.area(e);
            if group.name != "line3DChart" || area.fill == Paint::None {
                area
            } else {
                BoxLook { line: LineLook { paint: area.fill, ..Default::default() }, ..area }
            }
        };
        SeriesLook {
            index,
            area: area(s.child("spPr")),
            marker: if marked { self.marker(s.child("marker"), index) } else { None },
            points: s
                .kids("dPt")
                .filter_map(|p| {
                    let marker = p.child("marker").map(|m| self.marker(Some(m), index));
                    Some(PointLook { at: p.child_val("idx")?.parse().ok()?, area: area(p.child("spPr")), marker })
                })
                .collect(),
            labels: labels.filter(|l| !l.child("delete").is_some_and(|d| d.flag("val", true))).and(whole).and_then(shown),
            point_labels,
            errors: s.kids("errBars").map(|e| self.errors(e)).collect(),
            range: deep(s, "dlblRangeCache", 0)
                .into_iter()
                .flat_map(|c| c.kids("pt"))
                .filter_map(|p| Some((p.attr("idx")?.parse().ok()?, p.child("v")?.text.clone())))
                .take(10_000)
                .collect(),
        }
    }

    fn labels(&self, e: &El, base: Option<&LabelLook>, text: TextLook) -> LabelLook {
        let flag = |name: &str, of: fn(&LabelLook) -> bool| e.child(name).map_or_else(|| base.is_some_and(of), |v| v.flag("val", true));
        let own = e.path(&["tx", "rich"]).map(pieces).filter(|p| !p.is_empty());
        let mut text = e.child("txPr").map_or(text, |t| self.properties(t, text));
        if let Some(run) = e.path(&["tx", "rich"]).and_then(|r| first(r, "rPr", 0)) {
            text = self.run(run, text);
        }
        LabelLook {
            value: flag("showVal", |b| b.value),
            category: flag("showCatName", |b| b.category),
            series: flag("showSerName", |b| b.series),
            percent: flag("showPercent", |b| b.percent),
            place: match e.child_val("dLblPos") {
                Some("ctr") => LabelPlace::Center,
                Some("inEnd") => LabelPlace::InsideEnd,
                Some("inBase") => LabelPlace::InsideBase,
                Some("outEnd") => LabelPlace::OutsideEnd,
                Some("t") => LabelPlace::Above,
                Some("b") => LabelPlace::Below,
                Some("l") => LabelPlace::Left,
                Some("r") => LabelPlace::Right,
                Some(_) => LabelPlace::Auto,
                None => base.map_or(LabelPlace::Auto, |b| b.place),
            },
            format: match e.child("numFmt") {
                Some(f) if f.flag("sourceLinked", false) => None,
                Some(f) => f.attr("formatCode").map(str::to_string),
                None => base.and_then(|b| b.format.clone()),
            },
            text,
            separator: e.child("separator").map(|s| s.text.clone()).or_else(|| base.and_then(|b| b.separator.clone())),
            own,
            range: deep(e, "showDataLabelsRange", 0).map_or_else(|| base.is_some_and(|b| b.range), |v| v.flag("val", true)),
            moved: e.path(&["layout", "manualLayout"]).and_then(|m| {
                let by = |name: &str| m.child_val(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && v.abs() <= 1.0);
                Some([by("x")?, by("y").unwrap_or(0.0)])
            }),
        }
    }

    fn errors(&self, e: &El) -> ErrorLook {
        let value = e.child_val("val").and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
        let each = |name: &str| {
            let source = e.child(name)?;
            if let Some(f) = source.path(&["numRef", "f"]) {
                return Some(ErrorAmount::Each(crate::chart::chart_ref_from_file(&f.text)));
            }
            let literal = source.child("numLit")?;
            let mut values = vec![];
            for p in literal.kids("pt").take(10_000) {
                let at = p.attr("idx")?.parse::<usize>().ok()?.min(10_000);
                values.resize(values.len().max(at + 1), "0".to_string());
                *values.get_mut(at)? = p.child("v")?.text.trim().parse::<f64>().ok()?.to_string();
            }
            (!values.is_empty()).then(|| ErrorAmount::Each(format!("{{{}}}", values.join(","))))
        };
        let amount = |name: &str| match e.child_val("errValType") {
            Some("cust") => each(name),
            Some("percentage") => Some(ErrorAmount::Share(value / 100.0)),
            Some("stdDev") => Some(ErrorAmount::Deviation(value)),
            Some("stdErr") => Some(ErrorAmount::StandardError),
            _ => Some(ErrorAmount::Fixed(value)),
        };
        let bars = e.child_val("errBarType").unwrap_or("both");
        ErrorLook {
            across: e.child_val("errDir") == Some("x"),
            plus: if bars == "minus" { None } else { amount("plus") },
            minus: if bars == "plus" { None } else { amount("minus") },
            caps: !e.child("noEndCap").is_some_and(|c| c.flag("val", true)),
            line: self.line(e.path(&["spPr", "ln"])),
        }
    }
}

/// How much of a pattern its front color covers.
fn pattern_share(name: &str) -> f32 {
    if let Some(n) = name.strip_prefix("pct").and_then(|n| n.parse::<f32>().ok()) {
        return n / 100.0;
    }
    if name.starts_with("lt") {
        0.25
    } else if name.starts_with("dk") {
        0.5
    } else if name.starts_with("wd") || name.starts_with("nar") {
        0.4
    } else {
        0.3
    }
}

fn text_of(labels: Option<&LabelLook>) -> TextLook {
    labels.map_or(TextLook::default(), |l| l.text)
}

/// Labels that show something.
fn shown(l: LabelLook) -> Option<LabelLook> {
    (l.value || l.category || l.series || l.percent || l.range || l.own.is_some()).then_some(l)
}

fn place(e: &El) -> Option<Place> {
    let m = e.path(&["layout", "manualLayout"])?;
    let number = |name: &str| m.child_val(name).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && v.abs() <= 1.0);
    // From the edge of the chart, or else moved from its own place, which is left there.
    let edge = |name: &str| m.child_val(name) == Some("edge");
    if !(edge("xMode") && edge("yMode")) {
        return None;
    }
    Some(Place { x: number("x")?, y: number("y")?, w: number("w"), h: number("h"), inner: m.child_val("layoutTarget") == Some("inner") })
}

/// The words of a label, and the fields in them.
fn pieces(rich: &El) -> Vec<LabelPiece> {
    let mut out = vec![];
    for (i, p) in rich.kids("p").enumerate() {
        if i > 0 {
            out.push(LabelPiece::Text("\n".into()));
        }
        for r in &p.children {
            let text = || r.child("t").map(|t| LabelPiece::Text(t.text.clone()));
            out.extend(match (r.name.as_str(), r.attr("type")) {
                ("r", _) => text(),
                ("fld", Some("VALUE" | "YVALUE")) => Some(LabelPiece::Value),
                ("fld", Some("CATEGORYNAME" | "XVALUE")) => Some(LabelPiece::Category),
                ("fld", Some("SERIESNAME")) => Some(LabelPiece::Series),
                ("fld", Some("PERCENTAGE")) => Some(LabelPiece::Percent),
                ("fld", Some("CELLRANGE")) => Some(LabelPiece::Range),
                ("fld", _) => text(),
                ("br", _) => Some(LabelPiece::Text("\n".into())),
                _ => None,
            });
        }
    }
    out
}

/// The first `name` inside of `e`, which belongs to a newer version of the format.
fn deep<'a>(e: &'a El, name: &str, depth: usize) -> Option<&'a El> {
    e.child("extLst").and_then(|e| first(e, name, depth))
}

fn first<'a>(e: &'a El, name: &str, depth: usize) -> Option<&'a El> {
    if depth > 16 {
        return None;
    }
    e.children.iter().find_map(|k| if k.name == name { Some(k) } else { first(k, name, depth + 1) })
}
