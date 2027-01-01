use std::sync::Arc;

use super::{
    CellRef, Chart, Color, EngineError, ErrorAmount, ErrorBars, Json, LegendPos, RangeRef, Result, Series, Session, Trendline, TrendlineKind, bad,
    bool_param, cell_param_on, edit, f64_param, json, split_sheet, str_param, u32_param,
};

fn find_chart(s: &Session, p: &Json) -> Result<(usize, usize)> {
    let d = s.doc()?;
    let si = d.wb.active_sheet();
    let sh = d.wb.sheet(si).ok_or(EngineError::NoDocument)?;
    let idx = match u32_param(p, "chart") {
        Some(id) => sh.charts.iter().position(|c| c.id == id),
        None => sh.charts.len().checked_sub(1),
    };
    idx.map(|i| (si, i)).ok_or_else(|| bad("chart", "no chart on this sheet"))
}

fn with_chart(s: &mut Session, p: &Json, f: impl FnOnce(&mut Chart) -> Result<()>) -> Result<Json> {
    let (si, ci) = find_chart(s, p)?;
    edit(s, |cx| {
        let c = cx.sheet_mut(si)?.charts.get_mut(ci).ok_or_else(|| bad("chart", "no such chart"))?;
        f(c)?;
        Ok(json!({"chart": c.id}))
    })
}

pub(super) fn add_element(s: &mut Session, p: &Json) -> Result<Json> {
    let el = str_param(p, "element").unwrap_or("title").to_string();
    let on = bool_param(p, "on").unwrap_or(true);
    let amount = if el == "errorBars" && on { error_amount(s, p)? } else { ErrorAmount::default() };
    let pos = str_param(p, "position").map(str::to_string);
    with_chart(s, p, |c| {
        match el.as_str() {
            "title" => c.title = if on { c.title.clone().filter(|t| !t.is_empty()).or(Some("Chart Title".into())) } else { Some(String::new()) },
            "legend" => {
                c.legend = if !on {
                    LegendPos::None
                } else {
                    match pos.as_deref() {
                        Some("top") => LegendPos::Top,
                        Some("left") => LegendPos::Left,
                        Some("right") => LegendPos::Right,
                        _ => LegendPos::Bottom,
                    }
                }
            }
            "dataLabels" => {
                c.data_labels = on;
                c.pie_labels = Default::default();
            }
            "dataTable" => crate::cmd::insert::update_data_table(c, p, Some(on))?,
            "gridlines" => c.gridlines = on,
            "axisTitles" => {
                c.x_title = on.then(|| c.x_title.clone().unwrap_or_else(|| "Axis Title".into()));
                c.y_title = on.then(|| c.y_title.clone().unwrap_or_else(|| "Axis Title".into()));
            }
            "smooth" => {
                for s in &mut c.series {
                    s.smooth = on;
                }
            }
            "trendline" => {
                let only = u32_param(p, "series").map(|i| i as usize);
                if only.is_some_and(|i| i >= c.series.len()) {
                    return Err(bad("chart.addElement", "no such series"));
                }
                let targets: Vec<usize> = (0..c.series.len()).filter(|i| only.is_none_or(|o| o == *i)).collect();
                if !on {
                    for i in targets {
                        if let Some(se) = c.series.get_mut(i) {
                            se.trendlines.clear();
                        }
                    }
                    return Ok(());
                }
                let t = trendline_param(p)?;
                // Every series' kind in one pass: a combo series' kind looks back for its group's
                // first series, so asking per series is quadratic in a chart with many.
                let kinds = c.series_kinds();
                let eligible: Vec<usize> =
                    targets.into_iter().filter(|i| kinds.get(*i).is_some_and(|k| gridcraft_chart::supports_trendline(*k))).collect();
                if eligible.is_empty() {
                    return Err(bad("chart.addElement", "trendlines need a 2-D column, bar, line, area, scatter or bubble series"));
                }
                for i in eligible {
                    if let Some(se) = c.series.get_mut(i) {
                        se.trendlines.push(t.clone());
                    }
                }
            }
            "errorBars" => {
                let only = p.get("series").filter(|v| !v.is_null()).map(|v| v.as_u64().and_then(|i| usize::try_from(i).ok()).unwrap_or(usize::MAX));
                if only.is_some_and(|i| i >= c.series.len()) {
                    return Err(bad("chart.addElement", "no such series"));
                }
                let kinds = c.series_kinds();
                let can = |i: usize| kinds.get(i).is_some_and(|k| gridcraft_chart::supports_error_bars(*k));
                let mut some = false;
                for (_, se) in c.series.iter_mut().enumerate().filter(|(i, _)| only.is_none_or(|o| o == *i) && (!on || can(*i))) {
                    some = true;
                    set_error_bars(se, on.then(|| amount.clone()));
                }
                if !some && on {
                    return Err(bad("chart.addElement", "error bars need a 2-D column, bar, line, area, scatter or bubble series"));
                }
            }
            other => return Err(bad("chart.addElement", format!("unknown element `{other}`"))),
        }
        Ok(())
    })
}

/// Gives the values of `se` error bars of this amount in place of those they have, whose sides, caps
/// and line stay, or takes them. Those along the x values stay as they are.
fn set_error_bars(se: &mut Series, amount: Option<ErrorAmount>) {
    let Some(amount) = amount else { return se.error_bars.retain(|e| e.across) };
    match se.error_bars.iter_mut().find(|e| !e.across) {
        Some(e) => e.amount = amount,
        // The line Excel gives to new ones.
        None => {
            se.error_bars.push(ErrorBars { amount, caps: true, color: Some(Color::rgb(0x59, 0x59, 0x59)), width: Some(0.75), ..ErrorBars::default() })
        }
    }
}

/// How far the error bars of `chart.addElement` go (the error amounts of Excel's Format Error Bars
/// pane).
fn error_amount(s: &Session, p: &Json) -> Result<ErrorAmount> {
    const CMD: &str = "chart.addElement";
    let (si, ci) = find_chart(s, p)?;
    // (The model has the 3-D charts of a file as flat ones.)
    let solid = s.doc()?.wb.sheet(si).and_then(|sh| {
        let id = sh.charts.get(ci)?.id;
        let kept = sh.preserved.as_ref()?.charts.iter().find(|k| k.id == id)?;
        let part = kept.parts.iter().find(|p| p.name == kept.part)?;
        Some(part.data.windows(7).any(|w| w == b"3DChart"))
    });
    if solid == Some(true) {
        return Err(bad(CMD, "a 3-D chart has no error bars"));
    }
    let value = |default: f64| match p.get("value").filter(|v| !v.is_null()) {
        None => Ok(default),
        Some(v) => v.as_f64().filter(|v| v.is_finite() && *v >= 0.0).ok_or_else(|| bad(CMD, "`value` must be a number, zero or more")),
    };
    Ok(match str_param(p, "type").unwrap_or("standardError") {
        "standardError" => ErrorAmount::StandardError,
        "standardDeviation" => ErrorAmount::StandardDeviation(value(1.0)?),
        "percentage" => ErrorAmount::Percentage(value(5.0)?),
        "fixedValue" => ErrorAmount::Fixed(value(0.1)?),
        "cells" => {
            let cells = |name: &str| {
                let text = str_param(p, name).map(|t| t.trim().trim_start_matches('=').trim()).filter(|t| !t.is_empty());
                text.map(|t| line_of_cells(s, t).ok_or_else(|| bad(CMD, format!("`{name}` must be cells in a row or a column")))).transpose()
            };
            let (plus, minus) = (cells("plus")?, cells("minus")?);
            if plus.is_none() && minus.is_none() {
                return Err(bad(CMD, "missing `plus` or `minus`"));
            }
            ErrorAmount::Cells { minus: minus.or_else(|| plus.clone()), plus }
        }
        other => return Err(bad(CMD, format!("unknown error bars type `{other}`"))),
    })
}

/// The reference, with its sheet, of cells in a row or a column written as `text`.
fn line_of_cells(s: &Session, text: &str) -> Option<String> {
    let d = s.doc().ok()?;
    let (sheet, body) = split_sheet(text);
    let si = match sheet {
        Some(n) => d.wb.sheet_index(&n)?,
        None => d.wb.active_sheet(),
    };
    let r = RangeRef::parse(body).filter(|r| (r.width() == 1 || r.height() == 1) && r.count() <= 1_000_000)?;
    let abs = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row + 1);
    let name = gridcraft_formula::quote_sheet(&d.wb.sheet(si)?.name);
    Some(if r.count() == 1 { format!("{name}!{}", abs(r.start)) } else { format!("{name}!{}:{}", abs(r.start), abs(r.end)) })
}

/// The trendline described by `chart.addElement`'s trendline parameters (Excel's Add Chart
/// Element ▸ Trendline choices, plus the Format Trendline options).
fn trendline_param(p: &Json) -> Result<Trendline> {
    let num = |k: &str| Trendline::clamp_forecast(f64_param(p, k).unwrap_or(0.0));
    let mut t = Trendline {
        forward: num("forward"),
        backward: num("backward"),
        display_equation: bool_param(p, "displayEquation").unwrap_or(false),
        display_r_squared: bool_param(p, "displayRSquared").unwrap_or(false),
        ..Trendline::default()
    };
    t.kind = match str_param(p, "type").unwrap_or("linear") {
        "linear" => TrendlineKind::Linear,
        // Excel's Linear Forecast: a linear trendline projected two periods ahead.
        "linearForecast" => {
            if t.forward == 0.0 {
                t.forward = 2.0;
            }
            TrendlineKind::Linear
        }
        "exponential" => TrendlineKind::Exponential,
        "logarithmic" => TrendlineKind::Logarithmic,
        "power" => TrendlineKind::Power,
        "polynomial" => TrendlineKind::Polynomial(u32_param(p, "order").unwrap_or(2).clamp(2, 6) as u8),
        "movingAverage" => TrendlineKind::MovingAverage(u32_param(p, "period").unwrap_or(2).clamp(2, 255)),
        other => return Err(bad("chart.addElement", format!("unknown trendline type `{other}`"))),
    };
    Ok(t)
}

pub(super) fn quick_layout(s: &mut Session, p: &Json) -> Result<Json> {
    let n = u32_param(p, "layout").unwrap_or(1);
    with_chart(s, p, |c| {
        let (legend, labels, grid, axes) = match n {
            2 => (LegendPos::Top, true, false, false),
            3 => (LegendPos::Bottom, false, true, false),
            4 => (LegendPos::Bottom, true, false, false),
            5 => (LegendPos::None, false, true, true),
            6 => (LegendPos::Right, false, true, true),
            _ => (LegendPos::Right, false, true, false),
        };
        c.legend = legend;
        c.data_labels = labels;
        c.pie_labels = Default::default();
        c.gridlines = grid;
        if axes {
            c.x_title.get_or_insert_with(|| "Axis Title".into());
            c.y_title.get_or_insert_with(|| "Axis Title".into());
        } else {
            c.x_title = None;
            c.y_title = None;
        }
        Ok(())
    })
}

pub(super) fn change_colors(s: &mut Session, p: &Json) -> Result<Json> {
    let explicit: Option<Vec<Color>> =
        p.get("colors").and_then(Json::as_array).map(|a| a.iter().filter_map(|c| c.as_str().and_then(Color::from_hex)).collect());
    let palette = str_param(p, "palette").unwrap_or("colorful").to_string();
    with_chart(s, p, |c| {
        for (i, se) in c.series.iter_mut().enumerate() {
            se.color = match &explicit {
                Some(cols) if !cols.is_empty() => cols.get(i % cols.len()).copied(),
                _ => match palette.as_str() {
                    "monochrome" => Some(Color::Theme(4, (-400 + (i as i16 * 200)).clamp(-800, 800))),
                    p if p.starts_with("accent") => {
                        let k: u8 = p.trim_start_matches("accent").parse().unwrap_or(1);
                        Some(Color::Theme(3 + k.clamp(1, 6), (-500 + i as i16 * 250).clamp(-800, 800)))
                    }
                    _ => None,
                },
            };
        }
        Ok(())
    })
}

pub(super) fn select_data(s: &mut Session, p: &Json) -> Result<Json> {
    let d = s.doc()?;
    // A new data range rebuilds the series, as in Excel's Select Data › Chart data range.
    let rebuilt = match str_param(p, "range") {
        Some(range) => {
            let range = range.trim_start_matches('=');
            let (sheet_name, body) = split_sheet(range);
            let src_si = match sheet_name {
                Some(n) => d.wb.sheet_index(&n).ok_or_else(|| bad("chart.selectData", "no such sheet"))?,
                None => d.wb.active_sheet(),
            };
            let r = RangeRef::parse(body).ok_or_else(|| bad("chart.selectData", "not a range"))?;
            if r.count() > 1_000_000 {
                return Err(bad("chart.selectData", "range too large for a chart"));
            }
            let src = d.wb.sheet(src_si).ok_or(EngineError::NoDocument)?;
            let by_rows = bool_param(p, "byRows").unwrap_or(r.width() > r.height() + 1);
            let series = crate::cmd::insert::series_from_range(src, r, by_rows);
            Some((series, format!("{}!{}", gridcraft_formula::quote_sheet(&src.name), r.a1()), by_rows))
        }
        None => None,
    };
    // Horizontal (Category) Axis Labels › Edit: one labels range for every series ("" clears).
    let categories = match str_param(p, "categories") {
        None => None,
        Some(t) if t.trim().trim_start_matches('=').is_empty() => Some(None),
        Some(t) => {
            let t = t.trim().trim_start_matches('=');
            let (sheet_name, body) = split_sheet(t);
            let si = match sheet_name {
                Some(n) => d.wb.sheet_index(&n).ok_or_else(|| bad("chart.selectData", "no such sheet"))?,
                None => d.wb.active_sheet(),
            };
            let r = RangeRef::parse(body).ok_or_else(|| bad("chart.selectData", "`categories` is not a range"))?;
            let name = d.wb.sheet(si).map(|sh| sh.name.clone()).ok_or(EngineError::NoDocument)?;
            let abs = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row + 1);
            Some(Some(format!("{}!{}:{}", gridcraft_formula::quote_sheet(&name), abs(r.start), abs(r.end))))
        }
    };
    let mut remove: Vec<usize> = p
        .get("removeSeries")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(Json::as_u64).filter_map(|i| usize::try_from(i).ok()).collect())
        .unwrap_or_default();
    remove.sort_unstable();
    remove.dedup();
    if rebuilt.is_none() && categories.is_none() && remove.is_empty() {
        return Err(bad("chart.selectData", "missing `range`, `categories` or `removeSeries`"));
    }
    with_chart(s, p, move |c| {
        if let Some((series, source, by_rows)) = rebuilt {
            replace_series(c, series);
            crate::cmd::insert::scatter_x_from_first(c.kind, &mut c.series);
            c.source = Some(source);
            c.by_rows = by_rows;
        }
        for i in remove.iter().rev() {
            if *i < c.series.len() && c.series.len() > 1 {
                c.series.remove(*i);
            }
        }
        if let Some(cats) = categories {
            for se in &mut c.series {
                se.categories = cats.clone();
            }
        }
        Ok(())
    })
}

/// Gives `c` series made from other cells. Each keeps the look and the trendlines of the one in its
/// place, as in Excel.
pub(crate) fn replace_series(c: &mut Chart, series: Vec<Series>) {
    let old = std::mem::replace(&mut c.series, series);
    for (new, old) in c.series.iter_mut().zip(old) {
        *new = Series {
            name: new.name.take(),
            categories: new.categories.take(),
            values: std::mem::take(&mut new.values),
            bubble_sizes: new.bubble_sizes.take(),
            number_format: new.number_format.take(),
            innermost_categories: new.innermost_categories,
            ..old
        };
    }
}

/// Changes one scatter series without rebuilding the chart's data block.
pub(super) fn set_scatter_series_x(s: &mut Session, p: &Json) -> Result<Json> {
    use crate::chart_data::{MAX_CELLS, block};
    use gridcraft_model::ChartKind::{Scatter, ScatterLines};

    const CMD: &str = "chart.setScatterSeriesX";
    if let Some(chart_id) = p.get("chart")
        && chart_id.as_u64().and_then(|id| u32::try_from(id).ok()).is_none()
    {
        return Err(bad(CMD, "invalid chart id"));
    }
    let index = p.get("series").and_then(Json::as_u64).and_then(|i| usize::try_from(i).ok()).ok_or_else(|| bad(CMD, "invalid series index"))?;
    let text = str_param(p, "xRange").ok_or_else(|| bad(CMD, "missing xRange"))?;
    let (sheet, chart_index) = find_chart(s, p)?;
    let doc = s.doc()?;
    let chart = doc.wb.sheet(sheet).and_then(|sh| sh.charts.get(chart_index)).ok_or_else(|| bad(CMD, "no such chart"))?;
    let series = chart.series.get(index).ok_or_else(|| bad(CMD, "no such series"))?;
    if chart.pivot.is_some() || !matches!(chart.kind, Scatter | ScatterLines) || !matches!(chart.series_kind(index), Scatter | ScatterLines) {
        return Err(bad(CMD, "the series must belong to a scatter chart linked to worksheet cells"));
    }

    let is_line = |r: RangeRef| r.width() == 1 || r.height() == 1;
    let (_, y) =
        block(&doc.wb, sheet, &series.values).filter(|(_, r)| is_line(*r)).ok_or_else(|| bad(CMD, "the Y values must be a local row or column"))?;
    let (x_sheet, x) = block(&doc.wb, sheet, text).filter(|(_, r)| is_line(*r)).ok_or_else(|| bad(CMD, "xRange must be a local row or column"))?;
    if x.count() > MAX_CELLS || x.count() != y.count() {
        return Err(bad(CMD, "xRange must have one cell per Y value and at most 1,000,000 cells"));
    }
    if series.categories.as_deref().and_then(|old| block(&doc.wb, sheet, old)) == Some((x_sheet, x)) {
        return Ok(json!({"chart": chart.id}));
    }

    let name = &doc.wb.sheet(x_sheet).ok_or(EngineError::NoDocument)?.name;
    let absolute = |c: CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row + 1);
    let reference = format!("{}!{}:{}", gridcraft_formula::quote_sheet(name), absolute(x.start), absolute(x.end));
    with_chart(s, p, move |c| {
        c.series.get_mut(index).ok_or_else(|| bad(CMD, "no such series"))?.categories = Some(reference);
        // The original rectangular source no longer describes all the chart inputs.
        c.source = None;
        Ok(())
    })
}

/// Points the chart's series at another block of cells on their sheet, keeping each series'
/// formatting, as dragging a corner of the selected chart's values outline does (#4389).
pub(super) fn set_values_range(s: &mut Session, p: &Json) -> Result<Json> {
    use crate::chart_data::{ValuesError, chart_data, with_values};
    let text = str_param(p, "range").ok_or_else(|| bad("chart.setValuesRange", "missing `range`"))?;
    let (si, ci) = find_chart(s, p)?;
    let d = s.doc()?;
    let chart = d.wb.sheet(si).and_then(|sh| sh.charts.get(ci)).ok_or_else(|| bad("chart", "no such chart"))?;
    let Some(data) = chart_data(&d.wb, si, chart) else {
        return Err(bad("chart.setValuesRange", "the chart's series are not one block of cells"));
    };
    let (sheet_name, body) = split_sheet(text.trim().trim_start_matches('='));
    if let Some(n) = sheet_name
        && d.wb.sheet_index(&n) != Some(data.sheet)
    {
        return Err(bad("chart.setValuesRange", "the range must be on the sheet the chart's data is on"));
    }
    let to = RangeRef::parse(body).ok_or_else(|| bad("chart.setValuesRange", "not a range"))?;
    let new = with_values(&d.wb, si, chart, to).map_err(|e| match e {
        ValuesError::NotABlock => bad("chart.setValuesRange", "the chart's series are not one block of cells"),
        ValuesError::TooLarge => bad("chart.setValuesRange", "range too large for a chart"),
    })?;
    let values = format!("{}!{}", gridcraft_formula::quote_sheet(d.wb.sheet(data.sheet).map_or("", |sh| sh.name.as_str())), to.a1());
    with_chart(s, p, move |c| {
        c.series = new.series;
        c.source = new.source;
        c.by_rows = new.by_rows;
        Ok(())
    })
    .map(|r| json!({"chart": r["chart"], "values": values}))
}

pub(super) fn move_chart(s: &mut Session, p: &Json) -> Result<Json> {
    let (si, ci) = find_chart(s, p)?;
    let target = match p.get("sheet").and_then(Json::as_str) {
        Some(n) => Some(s.doc()?.wb.sheet_index(n).ok_or_else(|| bad("chart.move", "no such sheet"))?),
        None => None,
    };
    let at = cell_param_on(s, p, "at", target.unwrap_or(si))?;
    edit(s, |cx| {
        let from = cx.sheet_mut(si)?;
        let mut chart = from.charts.remove(ci);
        // What its file says of it goes with it.
        let kept = from.preserved.as_mut().filter(|_| target.is_some_and(|t| t != si)).and_then(|p| {
            let at = p.charts.iter().position(|k| k.id == chart.id)?;
            Some(Arc::make_mut(p).charts.remove(at))
        });
        if let Some(a) = at {
            chart.anchor.cell = a;
        }
        let dest = target.unwrap_or(si);
        let to = cx.sheet_mut(dest)?;
        to.charts.push(chart);
        if let Some(kept) = kept {
            Arc::make_mut(to.preserved.get_or_insert_with(Default::default)).charts.push(kept);
        }
        Ok(Json::Null)
    })
}

pub(super) fn format_series(s: &mut Session, p: &Json) -> Result<Json> {
    let idx = u32_param(p, "series").unwrap_or(0) as usize;
    let color = str_param(p, "color").and_then(Color::from_hex);
    with_chart(s, p, |c| {
        if let Some(se) = c.series.get_mut(idx) {
            se.color = color;
        }
        Ok(())
    })
}
