//! Edits of a kept chart of the newer kinds (histogram, waterfall, treemap…): as in
//! [`crate::chart_edit`], what the user changes is changed in its XML, and the rest (the color of
//! each box, the format of the texts, labels one by one…), which the model doesn't hold, stays.
//!
//! In a file their formulas are hidden names of the workbook (`_xlchart.v1.0`). The kept part has
//! the ranges instead ([`with_ranges`]), which get names again when it is saved ([`with_names`]).

use craft_xml::{El, Local, Node};
use gridcraft_model::{Chart, LegendPos, Workbook};

use crate::chart_edit::{add, parse, plain, put, remove};
use crate::chartex::{NAME_PREFIX, read_chartex, ref_range, write_chartex};

// The order of the children of each element, as its schema gives it.
const CHART: &[&str] = &["title", "plotArea", "legend", "extLst"];
const AXIS: &[&str] = &["catScaling", "valScaling", "title", "units", "majorGridlines", "minorGridlines", "majorTickMarks"];
const SERIES: &[&str] = &["tx", "spPr", "valueColors", "valueColorPositions", "dataPt", "dataLabels", "dataId", "layoutPr", "axisId", "extLst"];
const TITLE: &[&str] = &["tx", "spPr", "txPr", "extLst"];

/// Calls `each` on every formula of `e`.
fn formulas(e: &mut El, each: &mut impl FnMut(&mut El)) {
    for c in e.elements_mut() {
        if c.is(Local("f")) { each(c) } else { formulas(c, each) }
    }
}

fn write(root: &El) -> Vec<u8> {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{}", root.to_xml()).into_bytes()
}

/// The chart part `data` with its formulas as the model has them, and what `resolve` makes of them.
pub(crate) fn with_ranges(data: &[u8], resolve: impl Fn(&mut String)) -> Option<Vec<u8>> {
    let mut root = parse(&crate::xml::to_utf8(data))?;
    formulas(&mut root, &mut |f| {
        let mut text = crate::fmla::from_file(&crate::chart::chart_ref_from_file(f.deep_text().trim()));
        resolve(&mut text);
        f.children = vec![Node::Text(text)];
    });
    Some(write(&root))
}

/// The kept chart part `data` with a new name, added to `names`, for each of its ranges.
pub(crate) fn with_names(data: &[u8], names: &mut Vec<String>) -> Option<Vec<u8>> {
    let mut root = parse(data)?;
    formulas(&mut root, &mut |f| {
        let name = format!("{NAME_PREFIX}{}", names.len());
        names.push(f.deep_text());
        f.children = vec![Node::Text(name)];
    });
    Some(write(&root))
}

/// The chart part `data`, read as `old`, with what `new` (a chart of sheet `si`) has different, and
/// its formulas in order. `None` when it can't say all of it.
pub(crate) fn edited(data: &[u8], old: &Chart, new: &Chart, wb: &Workbook, si: usize) -> Option<(Vec<u8>, Vec<String>)> {
    let mut root = parse(data)?;
    let prefix = root.name.strip_suffix("chartSpace")?.to_string();
    if !crate::chart_edit::same_in_file(old, new) {
        if old.kind != new.kind || old.series.len() != new.series.len() {
            return None;
        }
        change(&mut root, &prefix, old, new, wb, si)?;
        if !says(&write(&root), new, wb) {
            return None;
        }
    }
    let mut used = vec![];
    formulas(&mut root, &mut |f| used.push(f.deep_text()));
    // A name the file doesn't define.
    if used.iter().any(|f| f.to_ascii_lowercase().contains("_xlchart.")) {
        return None;
    }
    Some((write(&root), used))
}

fn says(data: &[u8], new: &Chart, wb: &Workbook) -> bool {
    let Some(mut got) = crate::xml::parse(data).ok().and_then(|root| read_chartex(&root)) else { return false };
    let mut new = new.clone();
    for ch in [&mut got, &mut new] {
        plain(ch, &wb.theme);
        // No title is said in two ways.
        for title in [&mut ch.title, &mut ch.x_title, &mut ch.y_title] {
            title.take_if(|t| t.is_empty());
        }
    }
    crate::chart_edit::same_in_file(&got, &new)
}

fn change(root: &mut El, prefix: &str, old: &Chart, new: &Chart, wb: &Workbook, si: usize) -> Option<()> {
    let mut refs = vec![];
    let mut made = parse(write_chartex(wb, si, new, &mut refs).as_bytes())?;
    let mut refs = refs.into_iter();
    formulas(&mut made, &mut |f| f.children = refs.next().map(Node::Text).into_iter().collect());
    give(&mut made, prefix);
    if !root.has_attr("xmlns:a") {
        root.set_attr("xmlns:a", "http://schemas.openxmlformats.org/drawingml/2006/main");
    }

    // Other cells, wherever they are named: also in what the model doesn't read.
    let mut moved: Vec<(&str, &str)> = vec![];
    for (a, b) in old.series.iter().zip(&new.series) {
        let pairs = [(Some(a.values.as_str()), Some(b.values.as_str())), (a.categories.as_deref(), b.categories.as_deref())];
        for (a, b) in pairs {
            match (a, b) {
                (None, None) => {}
                (Some(a), Some(b)) if moved.iter().all(|(from, to)| *from != a || *to == b) => moved.push((a, b)),
                _ => return None,
            }
        }
    }
    formulas(root, &mut |f| {
        let text = f.deep_text();
        let Some((_, to)) = moved.iter().find(|(from, to)| *from == text && from != to) else { return };
        f.children = vec![Node::Text((*to).to_string())];
        match ref_range(wb, si, to).is_some_and(|(_, r)| r.height() == 1 && r.width() > 1) {
            true => f.set_attr("dir", "row"),
            false => drop(f.remove_attr("dir")),
        }
    });

    let chart = root.child_mut(Local("chart"))?;
    let made = made.child(Local("chart"))?;
    if old.title != new.title {
        title(chart, new.title.as_deref(), made.child(Local("title")), CHART);
    }
    if old.legend != new.legend {
        match (chart.child_mut(Local("legend")), made.child(Local("legend"))) {
            (Some(legend), Some(made)) if new.legend != LegendPos::None => legend.set_attr("pos", made.attr("pos")?),
            (_, Some(made)) => put(chart, made.clone(), CHART),
            (_, None) => remove(chart, &["legend"]),
        }
    }
    let (plot, made) = (chart.child_mut(Local("plotArea"))?, made.child(Local("plotArea"))?);
    for (scale, old_title, new_title) in [("catScaling", &old.x_title, &new.x_title), ("valScaling", &old.y_title, &new.y_title)] {
        let of = |a: &&El| a.is(Local("axis")) && a.child(Local(scale)).is_some();
        let (Some(axis), Some(made)) = (plot.elements_mut().find(|a| of(&&**a)), made.elements().find(of)) else { continue };
        if old_title != new_title {
            title(axis, new_title.as_deref(), made.child(Local("title")), AXIS);
        }
        if old.gridlines != new.gridlines && scale == "valScaling" {
            match made.child(Local("majorGridlines")) {
                Some(lines) => put(axis, lines.clone(), AXIS),
                None => remove(axis, &["majorGridlines"]),
            }
        }
    }

    let region = plot.child_mut(Local("plotAreaRegion"))?;
    let made: Vec<&El> = made.child(Local("plotAreaRegion"))?.elements().filter(|s| drawn(s)).collect();
    let hidden = |s: &El| matches!(s.attr("hidden").map(str::trim), Some("1" | "true" | "on" | "t"));
    // As they are read: the hidden ones, which only some kinds have, at the end.
    let mut own: Vec<&mut El> = region.elements_mut().filter(|s| drawn(s)).collect();
    own.sort_by_key(|s| hidden(s));
    for (((s, made), old_s), new_s) in own.into_iter().zip(made).zip(&old.series).zip(&new.series) {
        if old_s.name != new_s.name {
            match made.child(Local("tx")) {
                Some(tx) => put(s, tx.clone(), SERIES),
                None => remove(s, &["tx"]),
            }
        }
        if old_s.color != new_s.color {
            // The boxes with a color of their own take the new one.
            remove(s, &["dataPt"]);
            put(s, made.child(Local("spPr"))?.clone(), SERIES);
            made.elements().filter(|e| e.is(Local("dataPt"))).for_each(|p| add(s, p.clone(), SERIES));
        }
        if old.data_labels != new.data_labels {
            match made.child(Local("dataLabels")) {
                Some(labels) => put(s, labels.clone(), SERIES),
                None => remove(s, &["dataLabels"]),
            }
        }
    }
    Some(())
}

/// Whether `e` is a series of the model, not the line that goes with one.
fn drawn(e: &El) -> bool {
    e.is(Local("series")) && e.attr("layoutId") != Some("paretoLine")
}

/// Gives the prefix of this part to `e`, written with `cx:`.
fn give(e: &mut El, prefix: &str) {
    if let Some(n) = e.name.strip_prefix("cx:") {
        e.name = format!("{prefix}{n}");
    }
    e.elements_mut().for_each(|c| give(c, prefix));
}

/// Puts `text` in the title of `e`, in the format it had.
fn title(e: &mut El, text: Option<&str>, made: Option<&El>, order: &[&str]) {
    let (Some(text), Some(made)) = (text.filter(|t| !t.is_empty()), made) else { return remove(e, &["title"]) };
    let Some(own) = e.child_mut(Local("title")) else { return put(e, made.clone(), order) };
    if let Some(tx) = made.child(Local("tx")) {
        put(own, tx.clone(), TITLE);
    }
    // The format comes with the text again, in runs: the first one says it all now.
    let Some(body) = own.child_mut(Local("txPr")) else { return };
    let mut first = true;
    body.children.retain_mut(|n| {
        let Node::El(p) = n else { return true };
        if !p.is(Local("p")) {
            return true;
        }
        let keep = std::mem::replace(&mut first, false);
        let mut written = false;
        p.children.retain_mut(|n| {
            let Node::El(r) = n else { return true };
            if !matches!(r.local(), "r" | "br" | "fld") {
                return true;
            }
            let Some(t) = r.child_mut(Local("t")).filter(|_| !written) else { return false };
            t.children = vec![Node::Text(text.to_string())];
            written = true;
            true
        });
        keep
    });
}
