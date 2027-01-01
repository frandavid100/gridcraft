//! Edits of a chart kept as its file had it ([`gridcraft_model::PreservedChart`]): what the user
//! changes is changed in its XML, and the rest (axis bounds, fonts, gaps, label places, layouts,
//! 3-D views…), which the model doesn't hold, stays. What changes is taken from the chart as
//! [`crate::chart::write_chart`] makes it from the model. The result is read back: if it isn't the
//! chart the user has, it is not used.

use craft_xml::{El, Local, Node};
use gridcraft_model::{Chart, ChartKind, Color, LegendPos, PieLabels, Series, Theme, Workbook};

use crate::chart::{ChartReadBudget, drawn_groups, literal_name_from_file, num_data, plot_cached, primary_axes, read_chart_with_budget, write_chart};

const NS_C: [&str; 2] = ["http://schemas.openxmlformats.org/drawingml/2006/chart", "http://purl.oclc.org/ooxml/drawingml/chart"];
const NS_A: [&str; 2] = ["http://schemas.openxmlformats.org/drawingml/2006/main", "http://purl.oclc.org/ooxml/drawingml/main"];

// The order of the children of each element, as its schema gives it.
const SPACE: &[&str] = &[
    "date1904",
    "lang",
    "roundedCorners",
    "AlternateContent",
    "style",
    "clrMapOvr",
    "pivotSource",
    "protection",
    "chart",
    "spPr",
    "txPr",
    "externalData",
    "printSettings",
    "userShapes",
    "extLst",
];
const CHART: &[&str] = &[
    "title",
    "autoTitleDeleted",
    "pivotFmts",
    "view3D",
    "floor",
    "sideWall",
    "backWall",
    "plotArea",
    "legend",
    "plotVisOnly",
    "dispBlanksAs",
    "showDLblsOverMax",
    "extLst",
];
const AXIS: &[&str] = &["axId", "scaling", "delete", "axPos", "majorGridlines", "minorGridlines", "title", "numFmt"];
const TITLE: &[&str] = &["tx", "layout", "overlay", "spPr", "txPr", "extLst"];
const SERIES: &[&str] = &[
    "idx",
    "order",
    "tx",
    "spPr",
    "invertIfNegative",
    "pictureOptions",
    "marker",
    "explosion",
    "dPt",
    "dLbls",
    "trendline",
    "errBars",
    "cat",
    "xVal",
    "val",
    "yVal",
    "bubbleSize",
    "bubble3D",
    "shape",
    "smooth",
    "extLst",
];
const GROUP: &[&str] = &[
    "barDir",
    "wireframe",
    "ofPieType",
    "scatterStyle",
    "radarStyle",
    "grouping",
    "varyColors",
    "ser",
    "dLbls",
    "gapWidth",
    "gapDepth",
    "overlap",
    "serLines",
    "dropLines",
    "hiLowLines",
    "upDownBars",
    "marker",
    "smooth",
    "firstSliceAng",
    "holeSize",
    "bubbleScale",
    "showNegBubbles",
    "sizeRepresents",
    "axId",
    "extLst",
];
const LABELS: &[&str] = &[
    "dLbl",
    "delete",
    "numFmt",
    "spPr",
    "txPr",
    "dLblPos",
    "showLegendKey",
    "showVal",
    "showCatName",
    "showSerName",
    "showPercent",
    "showBubbleSize",
    "separator",
    "showLeaderLines",
    "leaderLines",
    "extLst",
];
const LINE: &[&str] =
    &["noFill", "solidFill", "gradFill", "pattFill", "prstDash", "custDash", "round", "bevel", "miter", "headEnd", "tailEnd", "extLst"];
const SHAPE: &[&str] = &["xfrm", "custGeom", "prstGeom", "noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill", "ln", "effectLst"];
const FILLS: [&str; 6] = ["noFill", "solidFill", "gradFill", "blipFill", "pattFill", "grpFill"];

/// The chart part `data`, read as `old`, with what `new` (a chart of sheet `si`) has different.
/// `None` when it can't say all of it.
pub(crate) fn edited(data: &[u8], old: &Chart, new: &Chart, wb: &Workbook, si: usize) -> Option<Vec<u8>> {
    let mut root = parse(&crate::xml::to_utf8(data))?;
    let names = Names::of(&mut root)?;
    let mut made = parse(write_chart(wb, si, new, "").as_bytes())?;
    names.give(&mut made);
    let (from, to) = (old.series_kinds(), new.series_kinds());
    let mut edit = Edit { root, made, names, old, new, from, to, wb, si };
    edit.chart()?;
    edit.labels()?;
    edit.series()?;
    let root = edit.root;
    let bytes = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{}", root.to_xml()).into_bytes();
    says(&bytes, old, new, wb, si).then_some(bytes)
}

/// Whether `a` and `b` are the same chart in a file, which has no place for the range a chart was
/// made from.
pub(crate) fn same_in_file(a: &Chart, b: &Chart) -> bool {
    a == b || Chart { source: b.source.clone(), by_rows: b.by_rows, ..a.clone() } == *b
}

/// Whether the chart part `data` has the changes from `old` to `new`: it reads as `new`, or as `new`
/// does once it is written from the model (which has more than a file can say of some kinds: a
/// trendline of a pie…). What the user hasn't changed can read otherwise: a chart whose only series
/// with labels is taken out no longer has labels.
fn says(data: &[u8], old: &Chart, new: &Chart, wb: &Workbook, si: usize) -> bool {
    let Ok(root) = crate::xml::parse(data) else { return false };
    let bare = root.path(&["chart", "plotArea"]).is_some_and(|p| !p.children.iter().any(|a| a.name.ends_with("Ax")));
    let read = |root: &crate::xml::El| -> Option<Chart> {
        let mut budget = ChartReadBudget::new();
        let (mut ch, caches) = read_chart_with_budget(root, &mut budget)?;
        if budget.exceeded {
            return None;
        }
        if ch.pivot.is_some() {
            plot_cached(wb, si, &mut ch, &caches);
        }
        plain(&mut ch, &wb.theme);
        Some(ch)
    };
    let Some(got) = read(&root) else { return false };
    let (mut old, mut new) = (old.clone(), new.clone());
    plain(&mut old, &wb.theme);
    plain(&mut new, &wb.theme);
    let was = matched(&old.series, &new.series);
    let made = crate::xml::parse(write_chart(wb, si, &new, "").as_bytes());
    let Some(made) = made.ok().and_then(|root| read(&root)) else { return false };
    macro_rules! either {
        ($old:expr, $got:expr, $new:expr, $made:expr, $($field:ident)*) => {
            $(($got.$field == $new.$field || $got.$field == $made.$field || $old.is_some_and(|o| o.$field == $new.$field)))&&*
        };
    }
    let whole = either!(Some(&old), got, new, made, title legend data_labels data_table style hole_size first_slice_angle pie_labels pivot)
        // The pies of a combination chart are columns in the model, but have no axes.
        && (bare || either!(Some(&old), got, new, made, gridlines x_title y_title));
    let n = new.series.len();
    let kinds = Chart::series_kinds;
    let own = |j: usize| was.get(j).copied().flatten();
    whole
        && got.series.len() == n
        && made.series.len() == n
        && (kinds(&got) == kinds(&new) || kinds(&got) == kinds(&made) || (0..n).all(|j| own(j).is_some_and(|i| kinds(&old).get(i) == kinds(&new).get(j))))
        && (n > 0 || got.kind == new.kind || got.kind == made.kind)
        && got.series.iter().zip(&new.series).zip(&made.series).enumerate().all(|(j, ((got, new), made))| {
            let old = own(j).and_then(|i| old.series.get(i));
            either!(old, got, new, made, point_colors name categories values bubble_sizes color secondary smooth trendlines error_bars number_format innermost_categories)
        })
}

/// Makes what can be said in several ways be said in one: colors by their RGB, names unquoted.
pub(crate) fn plain(ch: &mut Chart, theme: &Theme) {
    let rgb = |c: &mut Color| {
        if let Some([r, g, b]) = c.resolve(theme) {
            *c = Color::rgb(r, g, b);
        }
    };
    for s in &mut ch.series {
        s.color.iter_mut().for_each(rgb);
        s.point_colors.iter_mut().for_each(|(_, c)| rgb(c));
        for t in &mut s.trendlines {
            t.color.iter_mut().for_each(rgb);
        }
        for e in &mut s.error_bars {
            e.color.iter_mut().for_each(rgb);
        }
        if let Some(n) = &mut s.name
            && let Some(text) = n.strip_prefix('"').and_then(|t| t.strip_suffix('"'))
        {
            *n = literal_name_from_file(text.replace("\"\"", "\""));
        }
    }
}

pub(crate) fn parse(xml: &[u8]) -> Option<El> {
    let limits = craft_xml::Limits {
        max_input: crate::package::MAX_PART as usize,
        max_depth: crate::xml::MAX_DEPTH,
        max_nodes: crate::xml::MAX_XML_NODES,
        ..craft_xml::Limits::DEFAULT
    };
    craft_xml::Options::default().with_limits(limits).parse(xml).ok()
}

/// The prefixes, with their colon, a part has for the chart and the drawing names.
struct Names {
    chart: String,
    drawing: String,
}

impl Names {
    fn of(root: &mut El) -> Option<Names> {
        let prefix = |root: &El, uris: [&str; 2]| {
            let found = root.ns_decls().find(|(_, uri)| uris.contains(uri)).map(|(p, _)| p.to_string())?;
            Some(if found.is_empty() { found } else { format!("{found}:") })
        };
        let chart = prefix(root, NS_C)?;
        if root.name != format!("{chart}chartSpace") {
            return None;
        }
        let drawing = match prefix(root, NS_A) {
            Some(p) => p,
            // Some writers declare it on each element that needs it.
            None if root.has_attr("xmlns:a") => return None,
            None => {
                let strict = root.ns_decls().any(|(_, uri)| uri == NS_C[1]);
                root.set_attr("xmlns:a", NS_A[usize::from(strict)]);
                "a:".to_string()
            }
        };
        Some(Names { chart, drawing })
    }

    /// Gives the names of this part to `e`, written with `c:` and `a:`.
    fn give(&self, e: &mut El) {
        if let Some(n) = e.name.strip_prefix("c:") {
            e.name = format!("{}{n}", self.chart);
        } else if let Some(n) = e.name.strip_prefix("a:") {
            e.name = format!("{}{n}", self.drawing);
        }
        e.elements_mut().for_each(|c| self.give(c));
    }

    fn fragment(&self, xml: &str) -> Option<El> {
        let mut e = parse(xml.as_bytes())?;
        self.give(&mut e);
        Some(e)
    }

    /// `<c:name val="…"/>`.
    fn val(&self, name: &str, val: impl ToString) -> El {
        El::new(format!("{}{name}", self.chart)).with_attr("val", val)
    }

    fn solid(&self, c: &Color, theme: &Theme) -> Option<El> {
        self.fragment(&format!("<a:solidFill>{}</a:solidFill>", color_xml(c, theme)?))
    }
}

/// A color as DrawingML has it: one of the theme's stays so.
fn color_xml(c: &Color, theme: &Theme) -> Option<String> {
    const SLOTS: [&str; 12] = ["bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"];
    let Color::Theme(i, tint) = c else { return crate::drawing::srgb(c, theme) };
    let Some(slot) = SLOTS.get(usize::from(*i)) else { return crate::drawing::srgb(c, theme) };
    let tint = i32::from(*tint) * 100;
    Some(match tint {
        0 => format!("<a:schemeClr val=\"{slot}\"/>"),
        t if t < 0 => format!("<a:schemeClr val=\"{slot}\"><a:lumMod val=\"{}\"/></a:schemeClr>", 100_000 + t),
        t => format!("<a:schemeClr val=\"{slot}\"><a:lumMod val=\"{}\"/><a:lumOff val=\"{t}\"/></a:schemeClr>", 100_000 - t),
    })
}

fn val<'a>(e: &'a El, name: &str) -> Option<&'a str> {
    e.child(Local(name)).and_then(|c| c.attr_local("val"))
}

/// Whether the child `name` is there and on, as it is without `val`.
fn on(e: &El, name: &str) -> bool {
    e.child(Local(name)).is_some_and(|c| c.attr_local("val").is_none_or(|v| matches!(v.trim(), "1" | "true" | "on" | "t")))
}

pub(crate) fn remove(e: &mut El, names: &[&str]) {
    e.children.retain(|n| !matches!(n, Node::El(c) if names.contains(&c.local())));
}

/// Puts `new` where `order` has it among the children of `e`, in place of the ones of its name.
pub(crate) fn put(e: &mut El, new: El, order: &[&str]) {
    let name = new.local().to_string();
    if let Some(first) = e.children.iter().position(|n| matches!(n, Node::El(c) if c.local() == name)) {
        let mut i = 0;
        e.children.retain(|n| {
            i += 1;
            i - 1 == first || !matches!(n, Node::El(c) if c.local() == name)
        });
        if let Some(slot) = e.children.get_mut(first) {
            *slot = Node::El(new);
        }
        return;
    }
    add(e, new, order);
}

/// The same, after the ones of its name.
pub(crate) fn add(e: &mut El, new: El, order: &[&str]) {
    let rank = |name: &str| order.iter().position(|o| *o == name);
    let own = rank(new.local()).unwrap_or(order.len());
    let before = |n: &Node| matches!(n, Node::El(c) if rank(c.local()).is_some_and(|r| r <= own));
    let at = e.children.iter().rposition(before).map_or(0, |i| i + 1);
    e.children.insert(at, Node::El(new));
}

/// Kinds drawn with lines, whose color is the line's.
fn line_like(k: ChartKind) -> bool {
    use ChartKind::*;
    matches!(k, Line | LineMarkers | LineStacked | LineStacked100 | LineStacked100Markers | Scatter | ScatterLines | Radar | Stock)
}

fn is_xy(k: ChartKind) -> bool {
    matches!(k, ChartKind::Scatter | ChartKind::ScatterLines | ChartKind::Bubble)
}

/// Kinds one element draws, with the same grouping: only the markers or lines of each series differ.
fn same_group(a: ChartKind, b: ChartKind) -> bool {
    gridcraft_model::same_family(a, b)
}

/// Whether a group has series that a filter of the chart hides.
fn filtered(group: &El) -> bool {
    let hidden = |e: &El| e.local().starts_with("filtered") && e.local().ends_with("Series");
    group.child(Local("extLst")).is_some_and(|x| x.elements().flat_map(El::elements).any(hidden))
}

/// The elements of a chart's series, in the order of the model: the group and the place in it.
fn series_places(plot: &El) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize, Option<u32>)> = vec![];
    for (g, group) in plot.children.iter().enumerate() {
        let Node::El(group) = group else { continue };
        if !group.local().ends_with("Chart") {
            continue;
        }
        for (s, ser) in group.children.iter().enumerate() {
            if let Node::El(ser) = ser
                && ser.local() == "ser"
            {
                found.push((g, s, val(ser, "order").and_then(|v| v.parse().ok())));
            }
        }
    }
    if found.iter().all(|(_, _, order)| order.is_some()) {
        found.sort_by_key(|(_, _, order)| *order);
    }
    found.into_iter().map(|(g, s, _)| (g, s)).collect()
}

fn read_series(plot: &El, (g, s): (usize, usize)) -> Option<&El> {
    let Node::El(group) = plot.children.get(g)? else { return None };
    let Node::El(ser) = group.children.get(s)? else { return None };
    Some(ser)
}

/// Which series of `old` each one of `new` was: the one with its values, or else the next one left,
/// which now shows other data.
fn matched(old: &[Series], new: &[Series]) -> Vec<Option<usize>> {
    let mut out = vec![None; new.len()];
    let mut free: Vec<Option<&Series>> = old.iter().map(Some).collect();
    let tests: [fn(&Series, &Series) -> bool; 2] = [|a, b| a.values == b.values && a.name == b.name, |a, b| a.values == b.values];
    for test in tests {
        for (j, s) in new.iter().enumerate() {
            if out.get(j).is_some_and(Option::is_some) {
                continue;
            }
            // Its own place first, so that charts of equal series keep them.
            let fits = |i: usize| free.get(i).copied().flatten().is_some_and(|o| test(o, s));
            let found = if fits(j) { Some(j) } else { (0..old.len()).find(|i| fits(*i)) };
            if let (Some(i), Some(slot)) = (found, out.get_mut(j)) {
                *slot = Some(i);
                if let Some(f) = free.get_mut(i) {
                    *f = None;
                }
            }
        }
    }
    for slot in out.iter_mut().filter(|s| s.is_none()) {
        let Some(i) = free.iter().position(Option::is_some) else { break };
        *slot = Some(i);
        if let Some(f) = free.get_mut(i) {
            *f = None;
        }
    }
    out
}

struct Edit<'a> {
    root: El,
    /// `new` written from the model, with the names of `root`.
    made: El,
    names: Names,
    old: &'a Chart,
    new: &'a Chart,
    /// The kinds the series of `old` and `new` are drawn as.
    from: Vec<ChartKind>,
    to: Vec<ChartKind>,
    wb: &'a Workbook,
    si: usize,
}

impl Edit<'_> {
    fn plot(&mut self) -> Option<&mut El> {
        self.root.child_mut(Local("chart"))?.child_mut(Local("plotArea"))
    }

    fn made(&self, path: &[&str]) -> Option<&El> {
        path.iter().try_fold(&self.made, |e, n| e.child(Local(n)))
    }

    /// The titles, legend, axes and the rest that isn't of a series.
    fn chart(&mut self) -> Option<()> {
        let (old, new) = (self.old, self.new);
        if old.pivot != new.pivot {
            return None;
        }
        if old.style != new.style {
            remove(&mut self.root, &["style"]);
            // The same, as later versions have it.
            self.root.children.retain(|n| !matches!(n, Node::El(e) if e.local() == "AlternateContent" && e.find(Local("style")).is_some()));
            let style = self.names.val("style", new.style);
            put(&mut self.root, style, SPACE);
        }
        if old.title != new.title {
            let made = self.made(&["chart", "title"]).cloned();
            let deleted = self.names.val("autoTitleDeleted", u8::from(new.title.as_deref() == Some("")));
            let chart = self.root.child_mut(Local("chart"))?;
            match new.title.as_deref().filter(|t| !t.is_empty()) {
                Some(text) => set_title(chart, text, made?, CHART, &self.names),
                None => remove(chart, &["title"]),
            }
            put(chart, deleted, CHART);
        }
        if old.legend != new.legend {
            let made = self.made(&["chart", "legend"]).cloned();
            let chart = self.root.child_mut(Local("chart"))?;
            match (chart.child_mut(Local("legend")), made) {
                (_, None) => remove(chart, &["legend"]),
                (Some(legend), Some(made)) if new.legend != LegendPos::None => {
                    // Where it was put by hand is no longer its place.
                    remove(legend, &["layout"]);
                    let pos = made.child(Local("legendPos"))?.clone();
                    put(legend, pos, &["legendPos"]);
                }
                (_, Some(made)) => put(chart, made, CHART),
            }
        }
        if old.data_table != new.data_table {
            let made = self.made(&["chart", "plotArea", "dTable"]).cloned();
            let plot = self.plot()?;
            match (plot.child_mut(Local("dTable")), made) {
                (_, None) => remove(plot, &["dTable"]),
                (Some(table), Some(made)) => {
                    for flag in made.elements() {
                        put(table, flag.clone(), &["showHorzBorder", "showVertBorder", "showOutline", "showKeys"]);
                    }
                }
                (None, Some(made)) => {
                    let last = |n: &Node| matches!(n, Node::El(e) if e.local().ends_with("Ax") || e.local().ends_with("Chart"));
                    let at = plot.children.iter().rposition(last)? + 1;
                    plot.children.insert(at, Node::El(made));
                }
            }
        }
        for (name, old, new) in [
            ("holeSize", u32::from(old.hole_size), u32::from(new.hole_size)),
            ("firstSliceAng", u32::from(old.first_slice_angle), u32::from(new.first_slice_angle)),
        ] {
            if old != new {
                let value = self.names.val(name, new);
                for g in self.plot()?.elements_mut() {
                    if g.is(Local("doughnutChart")) || (name == "firstSliceAng" && g.is(Local("pieChart"))) {
                        put(g, value.clone(), GROUP);
                    }
                }
            }
        }
        self.axes()
    }

    /// The primary axes, by their place among the elements of the plot area.
    fn primary(&self) -> Option<(Option<usize>, Option<usize>)> {
        let read = crate::xml::parse(self.root.to_xml().as_bytes()).ok()?;
        let plot = read.path(&["chart", "plotArea"])?;
        let axes = primary_axes(plot, &drawn_groups(plot));
        Some((axes.x, axes.y))
    }

    fn axes(&mut self) -> Option<()> {
        let (old, new) = (self.old, self.new);
        let titles = [(&old.x_title, &new.x_title), (&old.y_title, &new.y_title)];
        if old.gridlines == new.gridlines && titles.iter().all(|(a, b)| a == b) {
            return Some(());
        }
        let (x, y) = self.primary()?;
        let made_titles: Vec<Option<El>> = ["1", "2"]
            .into_iter()
            .map(|id| {
                self.made(&["chart", "plotArea"])?
                    .elements()
                    .find(|a| a.local().ends_with("Ax") && val(a, "axId") == Some(id))?
                    .child(Local("title"))
                    .cloned()
            })
            .collect();
        let grid = El::new(format!("{}majorGridlines", self.names.chart));
        for ((at, (old, new)), made) in [x, y].into_iter().zip(titles).zip(made_titles) {
            if old == new {
                continue;
            }
            let Some(axis) = at.and_then(|i| self.root.child_mut(Local("chart"))?.child_mut(Local("plotArea"))?.elements_mut().nth(i)) else {
                continue;
            };
            match (new, made) {
                (Some(text), Some(made)) => set_title(axis, text, made, AXIS, &self.names),
                _ => remove(axis, &["title"]),
            }
        }
        if old.gridlines != new.gridlines
            && let Some(axis) = y.and_then(|i| self.plot()?.elements_mut().nth(i))
        {
            remove(axis, &["majorGridlines"]);
            if new.gridlines {
                put(axis, grid, AXIS);
            }
        }
        Some(())
    }

    /// The data labels of every series.
    fn labels(&mut self) -> Option<()> {
        let (old, new) = (self.old, self.new);
        if old.data_labels == new.data_labels && old.pie_labels == new.pie_labels {
            return Some(());
        }
        let pies = new.pie_labels.clone();
        let flags = [("showVal", new.data_labels), ("showPercent", pies.percent.is_some()), ("showCatName", pies.category)];
        let wanted = flags.iter().any(|(_, on)| *on);
        let made = self.made(&["chart", "plotArea"])?.elements().find_map(|g| g.child(Local("dLbls")).cloned());
        let Names { chart, .. } = &self.names;
        let format = pies.percent.as_ref().filter(|_| old.pie_labels.percent != pies.percent).map(|code| {
            let own = code != PieLabels::PERCENT;
            El::new(format!("{chart}numFmt")).with_attr("formatCode", code).with_attr("sourceLinked", u8::from(!own))
        });
        let values: Vec<(&str, El)> = flags.iter().map(|(n, on)| (*n, self.names.val(n, u8::from(*on)))).collect();
        for g in self.plot()?.elements_mut().filter(|g| g.local().ends_with("Chart")) {
            if !wanted {
                remove(g, &["dLbls"]);
                g.elements_mut().filter(|s| s.is(Local("ser"))).for_each(|s| remove(s, &["dLbls"]));
                continue;
            }
            let pie = matches!(g.local(), "pieChart" | "pie3DChart" | "ofPieChart" | "doughnutChart");
            let set = |labels: &mut El| {
                for (name, value) in values.iter().filter(|(n, _)| pie || *n == "showVal") {
                    let _ = name;
                    put(labels, value.clone(), LABELS);
                }
                if let Some(format) = format.as_ref().filter(|_| pie) {
                    put(labels, format.clone(), LABELS);
                }
            };
            let taken_out = |l: &El| on(l, "delete");
            let mut whole = g.child(Local("dLbls")).filter(|l| !taken_out(l)).cloned().or_else(|| made.clone())?;
            remove(&mut whole, &["dLbl"]);
            set(&mut whole);
            for s in g.elements_mut().filter(|s| s.is(Local("ser"))) {
                match s.child_mut(Local("dLbls")) {
                    Some(own) if !taken_out(own) => set(own),
                    _ => put(s, whole.clone(), SERIES),
                }
            }
            if g.child(Local("dLbls")).is_some() {
                put(g, whole, GROUP);
            }
        }
        Some(())
    }

    fn series(&mut self) -> Option<()> {
        let (old, new) = (self.old, self.new);
        if old.series == new.series && self.from == self.to && (!old.series.is_empty() || old.kind == new.kind) {
            return Some(());
        }
        let places = series_places(self.root.child(Local("chart"))?.child(Local("plotArea"))?);
        if places.len() != old.series.len() {
            return None;
        }
        let made_plot = self.made(&["chart", "plotArea"])?;
        let made_places = series_places(made_plot);
        if made_places.len() != new.series.len() {
            return None;
        }
        let made: Vec<El> = made_places.iter().map(|at| read_series(made_plot, *at).cloned()).collect::<Option<_>>()?;
        let was = matched(&old.series, &new.series);
        // Each series of the new chart, and the place of the one it was.
        let mut done: Vec<(El, Option<usize>)> = vec![];
        for (j, (s, made)) in new.series.iter().zip(made).enumerate() {
            let kind = *self.to.get(j)?;
            let Some(i) = was.get(j).copied().flatten() else {
                done.push((made, None));
                continue;
            };
            let (plot, at) = (self.root.child(Local("chart"))?.child(Local("plotArea"))?, *places.get(i)?);
            let mut e = read_series(plot, at)?.clone();
            let from = *self.from.get(i)?;
            // The model has the scatter series of a combination chart as lines.
            let xy = matches!(plot.children.get(at.0), Some(Node::El(g)) if g.is(Local("scatterChart"))) && !is_xy(from);
            let bare = e.child(Local("spPr")).and_then(|s| s.child(Local("ln"))).is_some_and(|l| l.child(Local("noFill")).is_some());
            let own = if !xy {
                from
            } else if bare {
                ChartKind::Scatter
            } else {
                ChartKind::ScatterLines
            };
            self.one(&mut e, old.series.get(i)?, s, &made, (own, if from == kind { own } else { kind }))?;
            done.push((e, Some(i)));
        }
        let same = was.len() == old.series.len() && was.iter().enumerate().all(|(j, i)| *i == Some(j));
        if !same {
            number(&mut done, &self.names);
            if was.len() < old.series.len() {
                self.forget_entries(&was);
            }
        }
        // The scatter groups of a combination chart, whose series the model has as lines: they stay
        // while it is one. Lines on their own are of another group.
        let plot = self.root.child(Local("chart"))?.child(Local("plotArea"))?;
        let scatter = |g: usize| matches!(plot.children.get(g), Some(Node::El(e)) if e.is(Local("scatterChart")));
        let hidden: Vec<bool> = places.iter().zip(&self.from).map(|((g, _), from)| scatter(*g) && !is_xy(*from)).collect();
        // Whether every series stays in a group like the one it was in.
        let stays = |j: usize, i: usize| {
            let secondary = |c: &Chart, i: usize| c.series.get(i).is_some_and(|s| s.secondary);
            let drawn = if hidden[i] { new.kind == ChartKind::Combo } else { true };
            drawn && same_group(self.from[i], self.to[j]) && secondary(old, i) == secondary(new, j)
        };
        // The group of each one: a new one goes with the last one like it.
        let mut groups = vec![];
        for (j, i) in was.iter().enumerate() {
            let like = i.filter(|i| stays(j, *i)).or_else(|| if i.is_some() { None } else { (0..old.series.len()).rev().find(|i| stays(j, *i)) });
            groups.push(like.and_then(|i| places.get(i)).map(|(g, _)| *g));
        }
        // A new line that goes with the scatter series is written as they are.
        for (((e, was), _), kind) in done.iter_mut().zip(&groups).zip(&self.to).filter(|((_, g), _)| g.is_some_and(scatter)) {
            if was.is_none() && !is_xy(*kind) {
                if *kind == ChartKind::LineMarkers {
                    // The ones with only markers are the ones without a line.
                    let Names { chart, drawing } = &self.names;
                    if e.child(Local("spPr")).is_none() {
                        put(e, El::new(format!("{chart}spPr")), SERIES);
                    }
                    let sp = e.child_mut(Local("spPr"))?;
                    if sp.child(Local("ln")).is_none() {
                        put(sp, El::new(format!("{drawing}ln")), SHAPE);
                    }
                    let ln = sp.child_mut(Local("ln"))?;
                    remove(ln, &FILLS);
                    add(ln, El::new(format!("{drawing}noFill")), LINE);
                }
                for (from, to) in [("cat", "xVal"), ("val", "yVal")] {
                    if let Some(data) = e.child_mut(Local(from)) {
                        data.name = format!("{}{to}", self.names.chart);
                    }
                }
            }
        }
        // A stock group holds 3 or 4 series.
        let stock = self.to.contains(&ChartKind::Stock) && !(3..=4).contains(&new.series.len());
        if stock || new.series.is_empty() || groups.iter().any(Option::is_none) || (old.series.is_empty() && old.kind != new.kind) {
            return self.regroup(done);
        }
        let to = self.to.clone();
        let plot = self.plot()?;
        let empty = |n: &Node| matches!(n, Node::El(g) if g.local().ends_with("Chart") && g.child(Local("ser")).is_none());
        let was_empty: Vec<bool> = plot.children.iter().map(empty).collect();
        for (g, group) in plot.children.iter_mut().enumerate() {
            let Node::El(group) = group else { continue };
            if !group.local().ends_with("Chart") || group.child(Local("ser")).is_none() {
                continue;
            }
            let mine: Vec<usize> = groups.iter().enumerate().filter(|(_, at)| **at == Some(g)).map(|(j, _)| j).collect();
            let at = group.children.iter().position(|n| matches!(n, Node::El(e) if e.local() == "ser"))?;
            remove(group, &["ser"]);
            for (k, j) in mine.iter().enumerate() {
                group.children.insert(at + k, Node::El(done.get(*j)?.0.clone()));
            }
            // What the group says of the markers and lines of all its series.
            if mine.iter().any(|j| matches!(to.get(*j), Some(ChartKind::LineMarkers | ChartKind::LineStacked100Markers)))
                && let Some(m) = group.child_mut(Local("marker"))
            {
                m.set_attr("val", 1);
            }
            if mine.iter().any(|j| to.get(*j) == Some(&ChartKind::ScatterLines))
                && let Some(style) = group.child_mut(Local("scatterStyle")).filter(|s| s.attr("val") == Some("marker"))
            {
                style.set_attr("val", "lineMarker");
            }
        }
        // A group left without series draws nothing, and Excel has none, unless it has the ones a
        // filter of the chart hides.
        let mut was_empty = was_empty.into_iter();
        plot.children.retain(|n| was_empty.next() == Some(true) || !empty(n) || matches!(n, Node::El(g) if filtered(g)));
        Some(())
    }

    /// Takes the legend entries of the series that are gone, and renumbers the others.
    fn forget_entries(&mut self, was: &[Option<usize>]) {
        let Some(legend) = self.root.child_mut(Local("chart")).and_then(|c| c.child_mut(Local("legend"))) else { return };
        let count = self.old.series.len();
        let place = |i: usize| if i < count { was.iter().position(|w| *w == Some(i)) } else { Some(i - count + was.len()) };
        legend.children.retain_mut(|n| {
            let Node::El(e) = n else { return true };
            if e.local() != "legendEntry" {
                return true;
            }
            let Some(idx) = e.child_mut(Local("idx")) else { return true };
            match idx.attr("val").and_then(|v| v.parse().ok()).and_then(place) {
                Some(new) => idx.set_attr("val", new),
                None => return false,
            }
            true
        });
    }

    /// Changes in `e`, the series `old` drawn as `from`, what `new` has different, drawn as `to`;
    /// `made` is `new` from the model.
    fn one(&self, e: &mut El, old: &Series, new: &Series, made: &El, (from, to): (ChartKind, ChartKind)) -> Option<()> {
        if old.name != new.name {
            match made.child(Local("tx")) {
                Some(tx) => put(e, tx.clone(), SERIES),
                None => remove(e, &["tx"]),
            }
        }
        if is_xy(from) == is_xy(to) {
            let (cat, values) = if is_xy(to) { ("xVal", "yVal") } else { ("cat", "val") };
            if old.categories != new.categories {
                self.data(e, made, cat, new.categories.as_deref(), false);
            }
            if old.values != new.values || old.number_format != new.number_format {
                self.data(e, made, values, Some(&new.values), true);
            }
            if old.bubble_sizes != new.bubble_sizes && to == ChartKind::Bubble {
                self.data(e, made, "bubbleSize", new.bubble_sizes.as_deref(), true);
            }
        }
        if line_like(from) == line_like(to) {
            if old.color != new.color {
                self.paint(e, new.color.as_ref(), to)?;
            }
            if from != to && same_group(from, to) {
                self.marks(e, made, new.color.as_ref(), to);
            }
        }
        if old.point_colors != new.point_colors {
            self.points(e, old, new)?;
        }
        if old.smooth != new.smooth && matches!(to, k if line_like(k) && !matches!(k, ChartKind::Radar | ChartKind::Stock)) {
            put(e, self.names.val("smooth", u8::from(new.smooth)), SERIES);
        }
        if old.trendlines != new.trendlines {
            self.trendlines(e, old, new, made);
        }
        if old.error_bars != new.error_bars {
            self.error_bars(e, old, new, made);
        }
        Some(())
    }

    /// Other cells for the values or categories `name` of a series, in the format they had.
    fn data(&self, e: &mut El, made: &El, name: &str, formula: Option<&str>, number: bool) {
        let old = e.child(Local(name));
        let numbers = old.and_then(|o| o.child(Local("numRef")));
        let code = old.and_then(|o| o.find(Local("formatCode"))).map(|c| c.deep_text());
        // A scatter series of a combination chart is a line in the model.
        let other = match name {
            "xVal" => "cat",
            "yVal" => "val",
            _ => name,
        };
        let mut new = made.child(Local(name)).or_else(|| made.child(Local(other))).cloned();
        if let Some(new) = &mut new {
            new.name = format!("{}{name}", self.names.chart);
        }
        // Categories that are numbers or dates stay so.
        if !number
            && numbers.is_some()
            && new.as_ref().is_some_and(|n| n.child(Local("strRef")).is_some())
            && let Some(own) = self.names.fragment(&num_data(name, formula, None, self.wb, self.si))
        {
            new = Some(own);
        }
        match new {
            Some(mut new) => {
                if let Some(code) = code
                    && let Some(cache) = new.child_mut(Local("numRef")).and_then(|r| r.child_mut(Local("numCache")))
                    && let Some(own) = cache.child_mut(Local("formatCode"))
                {
                    own.children = vec![Node::Text(code)];
                }
                put(e, new, SERIES);
            }
            None => remove(e, &[name]),
        }
    }

    /// The color of a series drawn as `kind`, where that kind has it.
    fn paint(&self, e: &mut El, color: Option<&Color>, kind: ChartKind) -> Option<()> {
        let Names { chart, drawing } = &self.names;
        let fill = match color {
            Some(c) => Some(self.names.solid(c, &self.wb.theme)?),
            None => None,
        };
        // Takes the fills of `e` with a color, and puts the new one.
        let set = |e: &mut El, order: &[&str]| {
            if fill.is_some() {
                remove(e, &FILLS);
            } else {
                remove(e, &["solidFill", "gradFill", "pattFill"]);
            }
            if let Some(f) = &fill {
                add(e, f.clone(), order);
            }
        };
        if fill.is_some() && e.child(Local("spPr")).is_none() {
            put(e, El::new(format!("{chart}spPr")), SERIES);
        }
        let lines = line_like(kind) && !matches!(kind, ChartKind::Scatter | ChartKind::Stock);
        if let Some(sp) = e.child_mut(Local("spPr")) {
            if !line_like(kind) {
                set(sp, SHAPE);
                if fill.is_none()
                    && let Some(ln) = sp.child_mut(Local("ln"))
                {
                    set(ln, LINE);
                }
            } else {
                remove(sp, &["solidFill", "gradFill", "pattFill"]);
                if lines {
                    if fill.is_some() && sp.child(Local("ln")).is_none() {
                        put(sp, El::new(format!("{drawing}ln")).with_attr("w", 28575).with_attr("cap", "rnd"), SHAPE);
                    }
                    if let Some(ln) = sp.child_mut(Local("ln")) {
                        set(ln, LINE);
                    }
                } else if sp.child(Local("ln")).is_none() && kind == ChartKind::Scatter {
                    let none = El::new(format!("{drawing}noFill"));
                    put(sp, El::new(format!("{drawing}ln")).with_attr("w", 19050).with_child(none), SHAPE);
                }
            }
        }
        if line_like(kind) {
            if !lines && fill.is_some() {
                if e.child(Local("marker")).is_none() {
                    put(e, El::new(format!("{chart}marker")), SERIES);
                }
                let marker = e.child_mut(Local("marker"))?;
                if marker.child(Local("spPr")).is_none() {
                    put(marker, El::new(format!("{chart}spPr")), &["symbol", "size", "spPr", "extLst"]);
                }
            }
            // The markers go with the line, unless they are hollow.
            if let Some(sp) = e.child_mut(Local("marker")).and_then(|m| m.child_mut(Local("spPr"))) {
                if sp.child(Local("noFill")).is_none() && (!lines || sp.child(Local("solidFill")).is_some()) {
                    set(sp, SHAPE);
                }
                if let Some(ln) = sp.child_mut(Local("ln")).filter(|l| l.child(Local("solidFill")).is_some()) {
                    set(ln, LINE);
                }
            }
        }
        Some(())
    }

    /// The markers of a line, or the line of a scatter series, as `kind` has them.
    fn marks(&self, e: &mut El, made: &El, color: Option<&Color>, kind: ChartKind) {
        use ChartKind::*;
        match kind {
            LineMarkers | LineStacked100Markers => {
                if e.child(Local("marker")).is_some_and(|m| val(m, "symbol") == Some("none")) {
                    remove(e, &["marker"]);
                }
            }
            Line | LineStacked100 => {
                if let Some(none) = made.child(Local("marker")) {
                    put(e, none.clone(), SERIES);
                }
                // The color was the markers'.
                let line = e.child(Local("spPr")).and_then(|s| s.child(Local("ln")));
                if color.is_some() && line.is_none_or(|l| !["solidFill", "gradFill", "pattFill"].iter().any(|f| l.child(Local(f)).is_some())) {
                    self.paint(e, color, kind);
                }
                // Without markers nor line there would be nothing to see.
                if let Some(ln) = e.child_mut(Local("spPr")).and_then(|sp| sp.child_mut(Local("ln"))) {
                    remove(ln, &["noFill"]);
                }
            }
            ScatterLines => {
                if let Some(ln) = e.child_mut(Local("spPr")).and_then(|sp| sp.child_mut(Local("ln"))) {
                    remove(ln, &["noFill"]);
                }
            }
            Scatter => {
                if let Some(sp) = made.child(Local("spPr")) {
                    put(e, sp.clone(), SERIES);
                }
                if e.child(Local("marker")).is_some_and(|m| val(m, "symbol") == Some("none")) {
                    remove(e, &["marker"]);
                }
                if color.is_some() {
                    self.paint(e, color, kind);
                }
            }
            _ => {}
        }
    }

    /// The colors of single points.
    fn points(&self, e: &mut El, old: &Series, new: &Series) -> Option<()> {
        for (at, _) in old.point_colors.iter().filter(|(at, _)| !new.point_colors.iter().any(|(i, _)| i == at)) {
            let at = at.to_string();
            for p in e.elements_mut().filter(|p| p.is(Local("dPt")) && val(p, "idx") == Some(&at)) {
                if let Some(sp) = p.child_mut(Local("spPr")) {
                    remove(sp, &["solidFill", "gradFill"]);
                }
            }
        }
        for (at, color) in new.point_colors.iter().filter(|c| !old.point_colors.contains(c)) {
            let fill = self.names.solid(color, &self.wb.theme)?;
            let at = at.to_string();
            if !e.children(Local("dPt")).any(|p| val(p, "idx") == Some(&at)) {
                let point = format!("<c:dPt><c:idx val=\"{at}\"/><c:bubble3D val=\"0\"/><c:spPr/></c:dPt>");
                add(e, self.names.fragment(&point)?, SERIES);
            }
            let p = e.elements_mut().find(|p| p.is(Local("dPt")) && val(p, "idx") == Some(&at))?;
            if p.child(Local("spPr")).is_none() {
                let sp = El::new(format!("{}spPr", self.names.chart));
                put(p, sp, &["idx", "invertIfNegative", "marker", "bubble3D", "explosion", "spPr", "pictureOptions", "extLst"]);
            }
            let sp = p.child_mut(Local("spPr"))?;
            remove(sp, &FILLS);
            add(sp, fill, SHAPE);
        }
        Some(())
    }

    fn trendlines(&self, e: &mut El, old: &Series, new: &Series, made: &El) {
        let mut own: Vec<Option<El>> = e.children(Local("trendline")).take(16).cloned().map(Some).collect();
        let known = own.len() == old.trendlines.len();
        remove(e, &["trendline"]);
        let same: Vec<Option<usize>> = new.trendlines.iter().map(|t| old.trendlines.iter().position(|o| known && o == t)).collect();
        for (k, (t, made)) in new.trendlines.iter().zip(made.children(Local("trendline"))).enumerate() {
            let kept = same.get(k).copied().flatten().and_then(|i| own.get_mut(i)?.take());
            let line = kept.unwrap_or_else(|| {
                let mut made = made.clone();
                // One changed in its place keeps its line and the look of its equation.
                if let Some(o) = old.trendlines.get(k).filter(|_| known && !same.contains(&Some(k)))
                    && let Some(was) = own.get_mut(k).and_then(Option::take)
                {
                    const ORDER: &[&str] = &[
                        "name",
                        "spPr",
                        "trendlineType",
                        "order",
                        "period",
                        "forward",
                        "backward",
                        "intercept",
                        "dispRSqr",
                        "dispEq",
                        "trendlineLbl",
                    ];
                    if (o.color, o.width, o.dash) == (t.color, t.width, t.dash)
                        && let Some(sp) = was.child(Local("spPr"))
                    {
                        put(&mut made, sp.clone(), ORDER);
                    }
                    if made.child(Local("trendlineLbl")).is_some()
                        && let Some(label) = was.child(Local("trendlineLbl"))
                    {
                        put(&mut made, label.clone(), ORDER);
                    }
                }
                made
            });
            add(e, line, SERIES);
        }
    }

    fn error_bars(&self, e: &mut El, old: &Series, new: &Series, made: &El) {
        let own: Vec<El> = e.children(Local("errBars")).cloned().collect();
        let known = own.len() == old.error_bars.len();
        let made: Vec<&El> = made.children(Local("errBars")).collect();
        remove(e, &["errBars"]);
        for (k, bars) in new.error_bars.iter().enumerate() {
            let was = old.error_bars.iter().zip(&own).filter(|_| known).find(|(o, _)| o.across == bars.across);
            let one = match was {
                Some((o, was)) if o == bars => Some(was.clone()),
                // Another amount, in the same line.
                was => made.get(k).map(|made| {
                    let mut one = (*made).clone();
                    if let Some((_, was)) = was.filter(|(o, _)| (o.color, o.width, o.dash) == (bars.color, bars.width, bars.dash)) {
                        const ORDER: &[&str] = &["errDir", "errBarType", "errValType", "noEndCap", "plus", "minus", "val", "spPr", "extLst"];
                        remove(&mut one, &["spPr", "errDir"]);
                        for name in ["errDir", "spPr"] {
                            if let Some(own) = was.child(Local(name)) {
                                put(&mut one, own.clone(), ORDER);
                            }
                        }
                    }
                    one
                }),
            };
            if let Some(one) = one {
                add(e, one, SERIES);
            }
        }
    }

    /// Puts the series in the groups and axes the model gives them, each with what it can keep of
    /// its own. Groups and axes keep what they had where there are others like them.
    fn regroup(&mut self, done: Vec<(El, Option<usize>)>) -> Option<()> {
        let (x, y) = self.primary()?;
        let made = self.made(&["chart", "plotArea"])?.clone();
        let (from, to) = (self.from.clone(), self.to.clone());
        let old = self.plot()?.clone();
        let plane = |name: &str| name.replace("3D", "");
        let old_groups: Vec<&El> = old.elements().filter(|g| g.local().ends_with("Chart")).collect();
        let mut axes: Vec<El> = vec![];
        let mut groups: Vec<El> = vec![];
        for e in made.elements() {
            if e.local().ends_with("Ax") {
                axes.push(e.clone());
                continue;
            }
            if !e.local().ends_with("Chart") {
                continue;
            }
            let mut group = e.clone();
            // The group it was: the same element, drawn the same way.
            let way = |g: &El| (plane(g.local()), val(g, "barDir").map(str::to_string));
            let was =
                old_groups.iter().copied().find(|g| way(g) == way(e)).or_else(|| old_groups.iter().copied().find(|g| plane(g.local()) == e.local()));
            let stacking = |g: &El| val(g, "grouping").unwrap_or("").to_string();
            if let Some(was) = was {
                for name in ["varyColors", "gapWidth", "dropLines", "hiLowLines", "upDownBars"] {
                    if let Some(own) = was.child(Local(name)) {
                        put(&mut group, own.clone(), GROUP);
                    }
                }
                if stacking(was) == stacking(e) {
                    for name in ["overlap", "serLines"] {
                        if let Some(own) = was.child(Local(name)) {
                            put(&mut group, own.clone(), GROUP);
                        }
                    }
                }
            }
            // The series a filter of the chart hides, which are of the kind of their group.
            if let Some(hidden) = old_groups.iter().find(|g| g.local() == e.local() && filtered(g)).and_then(|g| g.child(Local("extLst"))) {
                put(&mut group, hidden.clone(), GROUP);
            }
            let whole = was.or(old_groups.first().copied()).and_then(|g| g.child(Local("dLbls")));
            if let Some(whole) = whole {
                let mut whole = whole.clone();
                free_labels(&mut whole);
                put(&mut group, whole, GROUP);
            }
            let bars = group.is(Local("barChart"));
            for s in group.elements_mut().filter(|s| s.is(Local("ser"))) {
                let j: usize = val(s, "order")?.parse().ok()?;
                let Some((own, Some(i))) = done.get(j) else { continue };
                let (a, b) = (*from.get(*i)?, *to.get(j)?);
                *s = self.adapt(own.clone(), s, self.new.series.get(j)?.color.as_ref(), (a, b), bars);
            }
            groups.push(group);
        }
        // The axes: of each pair, the one of the categories first.
        let old_axes: Vec<(usize, &El)> = old.elements().enumerate().filter(|(_, a)| a.local().ends_with("Ax")).collect();
        let at = |i: Option<usize>| old_axes.iter().find(|(k, _)| Some(*k) == i).map(|(_, a)| *a);
        let (x, y) = (at(x), at(y));
        let id = |a: Option<&El>| a.and_then(|a| val(a, "axId")).map(str::to_string);
        let second_y = old_axes.iter().map(|(_, a)| *a).find(|a| a.is(Local("valAx")) && id(Some(a)) != id(y) && id(Some(a)) != id(x));
        let second_x =
            old_axes.iter().map(|(_, a)| *a).find(|a| second_y.is_some_and(|y| val(y, "crossAx") == val(a, "axId")) && id(Some(a)) != id(x));
        for (axis, own) in axes.iter_mut().zip([x, y, second_x, second_y]) {
            let Some(own) = own else { continue };
            let values = |a: &El| a.is(Local("valAx"));
            if values(own) != values(axis) {
                continue;
            }
            let mut own = own.clone();
            let turned = val(&own, "axPos") != val(axis, "axPos");
            for name in ["axId", "axPos"] {
                put(&mut own, axis.child(Local(name))?.clone(), AXIS);
            }
            if let Some(cross) = own.child_mut(Local("crossAx")) {
                cross.set_attr("val", val(axis, "crossAx")?);
            }
            if let Some(title) = own.child_mut(Local("title")).filter(|_| turned) {
                // Its place and direction were the other side's.
                remove(title, &["layout"]);
                let mut bodies = vec![title];
                while let Some(e) = bodies.pop() {
                    for c in e.elements_mut() {
                        match c.local() {
                            "bodyPr" => drop((c.remove_attr("rot"), c.remove_attr("vert"))),
                            "tx" | "rich" | "txPr" => bodies.push(c),
                            _ => {}
                        }
                    }
                }
            }
            *axis = own;
        }
        let flat = old_groups.iter().any(|g| g.local().contains("3D"));
        let chart = self.root.child_mut(Local("chart"))?;
        if flat {
            remove(chart, &["view3D", "floor", "sideWall", "backWall"]);
        }
        let plot = chart.child_mut(Local("plotArea"))?;
        let mine = |n: &Node| matches!(n, Node::El(e) if e.local().ends_with("Chart") || e.local().ends_with("Ax"));
        let at = plot.children.iter().position(mine)?;
        plot.children.retain(|n| !mine(n));
        for (k, e) in groups.into_iter().chain(axes).enumerate() {
            plot.children.insert(at + k, Node::El(e));
        }
        Some(())
    }

    /// The series `own`, drawn as `from`, in the group of `made`, which draws it as `to`.
    fn adapt(&self, mut own: El, made: &El, color: Option<&Color>, (from, to): (ChartKind, ChartKind), bars: bool) -> El {
        let (xy, lines) = (is_xy(to), line_like(to));
        let mut allowed = vec!["idx", "order", "tx", "spPr", "dLbls", "extLst"];
        allowed.extend(if xy { ["xVal", "yVal"] } else { ["cat", "val"] });
        if !matches!(to, ChartKind::Pie | ChartKind::Doughnut | ChartKind::Radar) {
            allowed.extend(["trendline", "errBars"]);
        }
        if bars || to == ChartKind::Bubble {
            allowed.push("invertIfNegative");
        }
        if lines {
            allowed.push("marker");
            if !matches!(to, ChartKind::Radar) {
                allowed.push("smooth");
            }
        }
        if line_like(from) == lines {
            allowed.push("dPt");
        } else {
            // A line's color is not an area's.
            remove(&mut own, &["spPr"]);
        }
        if to == ChartKind::Bubble {
            allowed.extend(["bubbleSize", "bubble3D"]);
        }
        own.children.retain(|n| !matches!(n, Node::El(e) if !allowed.contains(&e.local())));
        for e in made.elements().filter(|e| allowed.contains(&e.local())) {
            if own.child(Local(e.local())).is_none() && !matches!(e.local(), "trendline" | "dPt") {
                add(&mut own, e.clone(), SERIES);
            }
        }
        if lines {
            self.marks(&mut own, made, color, to);
        }
        if let Some(labels) = own.child_mut(Local("dLbls")) {
            free_labels(labels);
        }
        for bars in own.elements_mut().filter(|e| e.is(Local("errBars"))) {
            if xy && bars.child(Local("errDir")).is_none() {
                let y = self.names.val("errDir", "y");
                put(bars, y, &["errDir"]);
            }
        }
        if !xy {
            own.children.retain(|n| !matches!(n, Node::El(e) if e.local() == "errBars" && val(e, "errDir") == Some("x")));
        }
        // Of what later versions add, what any series can have.
        if let Some(list) = own.child_mut(Local("extLst")) {
            list.children.retain(|n| matches!(n, Node::El(e) if e.elements().all(|e| matches!(e.local(), "uniqueId" | "datalabelsRange"))));
            if list.elements().next().is_none() {
                remove(&mut own, &["extLst"]);
            }
        }
        own
    }
}

/// Lets each label go where its kind of chart has it: a place of another kind is an error.
fn free_labels(labels: &mut El) {
    remove(labels, &["dLblPos", "showLeaderLines", "leaderLines"]);
    for l in labels.elements_mut().filter(|l| l.is(Local("dLbl"))) {
        remove(l, &["dLblPos"]);
    }
}

/// Numbers the series in their order, and gives the new ones a color of their own.
fn number(series: &mut [(El, Option<usize>)], names: &Names) {
    let index = |e: &El| val(e, "idx").and_then(|v| v.parse::<usize>().ok());
    let mut used: Vec<usize> = series.iter().filter(|(_, was)| was.is_some()).filter_map(|(e, _)| index(e)).collect();
    for (j, (e, was)) in series.iter_mut().enumerate() {
        put(e, names.val("order", j), SERIES);
        if was.is_none() {
            let free = (0..).find(|i| !used.contains(i)).unwrap_or(j);
            used.push(free);
            put(e, names.val("idx", free), SERIES);
        }
    }
}

/// Gives the title of `parent` (a chart or an axis) the words `text`, in the format it had. `made`
/// is the title for one without it.
fn set_title(parent: &mut El, text: &str, made: El, order: &[&str], names: &Names) {
    let Some(title) = parent.child_mut(Local("title")) else { return put(parent, made, order) };
    let Names { chart, drawing } = names;
    let old = title.child(Local("tx")).and_then(|t| t.child(Local("rich"))).or_else(|| title.child(Local("txPr")));
    let mut rich = El::new(format!("{chart}rich"));
    for name in ["bodyPr", "lstStyle"] {
        let own = old.and_then(|o| o.child(Local(name))).cloned();
        rich.push(own.unwrap_or_else(|| El::new(format!("{drawing}{name}"))));
    }
    let paragraphs: Vec<&El> = old.map(|o| o.children(Local("p")).collect()).unwrap_or_default();
    for (i, line) in text.split('\n').enumerate() {
        let like = paragraphs.get(i).or(paragraphs.last());
        let run = |p: &El| p.elements().find_map(|r| matches!(r.local(), "r" | "fld").then(|| r.child(Local("rPr")).cloned())?);
        let mut p = El::new(format!("{drawing}p"));
        if let Some(props) = like.and_then(|p| p.child(Local("pPr"))) {
            p.push(props.clone());
        }
        let mut r = El::new(format!("{drawing}r"));
        if let Some(props) = like.and_then(|p| run(p)).or_else(|| paragraphs.iter().find_map(|p| run(p))) {
            r.push(props);
        }
        r.push(El::new(format!("{drawing}t")).with_text(line));
        p.push(r);
        rich.push(p);
    }
    remove(title, &["txPr"]);
    put(title, El::new(format!("{chart}tx")).with_child(rich), TITLE);
}
