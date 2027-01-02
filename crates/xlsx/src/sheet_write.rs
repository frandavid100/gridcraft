//! Writing worksheet parts and the parts they own (tables, comments, drawings, charts).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use craft_xlsx::{
    Break as CraftBreak, Cell as CraftCell, CellError as CraftCellError, CellFormula as CraftFormula, CellRef as CraftCellRef,
    CellValue as CraftValue, Column as CraftColumn, ConditionalFormatting as CraftCf, DataValidations as CraftDvs, Features as CraftFeatures,
    FormulaKind as CraftFormulaKind, HeaderFooter as CraftHf, Hyperlink as CraftHyperlink, PageMargins as CraftMargins, PageSetup as CraftPageSetup,
    Pane as CraftPane, Print as CraftPrint, PrintOptions as CraftPrintOptions, Range as CraftRange, Row as CraftRow, Selection as CraftSelection,
    SheetFormat as CraftSheetFormat, SheetPart as CraftSheetPart, SheetView as CraftSheetView,
};
use gridcraft_core::{CellError, CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value};
use gridcraft_model::StackedAt;
use gridcraft_model::{
    Cell, CfOperator, CfRule, CfValueKind, Color, CondFormat, DataBarAxis, DataBarDirection, ErrorStyle, FilterCriterion, Formula, Hyperlink,
    LineInfo, NoteBox, NoteCorner, Orientation, PageOrder, Sheet, Sparkline, SparklineAxis, SparklineEmpty, SparklineKind, Style, Table, TotalsFn,
    Validation, ValidationKind, Workbook, default_icon_thresholds, icon_count,
};

use crate::drawing::{Obj, image_content_type, image_ext};
use crate::fmla::text_to_file;
use crate::styles::{color_attrs, dxf_id, dxf_xml};
use crate::tables::{col_width_to_px, paper_id, px_to_col_width, px_to_pt};
use crate::write::{
    CT_CHART, CT_COMMENTS, CT_DRAWING, CT_QUERY_TABLE, CT_TABLE, CT_THREADED_COMMENTS, NS_MAIN, NS_REL, NS_THREADED, Out, REL_THREADED_COMMENT, Rels,
    XML_DECL, x14_cf_rule_guid,
};
use crate::xml::{encode_xstring, esc, esc_attr, num};

/// The worksheet extension holding Excel 2010 conditional formats.
const EXT_X14_CF: &str = "{78C0D931-6437-407d-A8EE-F0AAD7539E65}";

mod parts;
mod rules;

pub(crate) use parts::password_attrs;
use parts::{
    autofilter_xml, comments_xml, protected_ranges_xml, query_field_ids, remap_query_fields, table_columns, table_filter, table_name, table_xml,
    thread_ids, threaded_xml, vml_xml,
};
use rules::{cf_rule_xml, list_too_long, solid_bar_x14, validation_xml, x14_cf_rule_xml};

fn sqref(ranges: &[RangeRef]) -> String {
    ranges.iter().map(|r| r.a1()).collect::<Vec<_>>().join(" ")
}

fn to_craft_cell_ref(c: CellRef) -> CraftCellRef {
    CraftCellRef::new(c.row, c.col)
}

fn to_craft_range(r: RangeRef) -> CraftRange {
    CraftRange::new(to_craft_cell_ref(r.start), to_craft_cell_ref(r.end))
}

fn to_craft_error(e: CellError) -> CraftCellError {
    match e {
        CellError::Null => CraftCellError::Null,
        CellError::Div0 => CraftCellError::Div0,
        CellError::Value => CraftCellError::Value,
        CellError::Ref => CraftCellError::Ref,
        CellError::Name => CraftCellError::Name,
        CellError::Num => CraftCellError::Num,
        CellError::NA => CraftCellError::NA,
        CellError::GettingData => CraftCellError::GettingData,
        CellError::Spill => CraftCellError::Spill,
        CellError::Calc => CraftCellError::Calc,
        _ => CraftCellError::Value,
    }
}

fn parse_craft_fragment(xml: &str) -> Option<craft_xml::El> {
    let opts = craft_xml::Options::default().with_limits(craft_xml::Limits {
        max_input: crate::package::MAX_PART as usize,
        max_depth: crate::xml::MAX_DEPTH,
        max_nodes: crate::xml::MAX_XML_NODES,
        ..craft_xml::Limits::DEFAULT
    });
    opts.parse(xml.as_bytes()).ok()
}

fn push_fragment_kids(root: &mut craft_xml::El, xml: &str) {
    if xml.is_empty() {
        return;
    }
    let wrapped = format!("<root xmlns:r=\"{NS_REL}\">{xml}</root>");
    if let Some(parsed) = parse_craft_fragment(&wrapped) {
        root.children.extend(parsed.children);
    }
}

pub fn write_sheet(wb: &Workbook, si: usize, selected: bool, out: &mut Out) -> (String, Rels) {
    let mut rels = Rels::default();
    let Some(sheet) = wb.sheet(si) else { return (String::new(), rels) };
    let nstyles = wb.styles.len() as u32;
    let sid = |s: gridcraft_model::StyleId| if s.0 < nstyles { s.0 } else { 0 };

    let folded: Vec<Table> = match &sheet.autofilter {
        Some(af) if !af.criteria.is_empty() => sheet
            .tables
            .iter()
            .cloned()
            .map(|mut t| {
                if t.header_row
                    && t.filter_button
                    && t.filter.is_empty()
                    && t.range.contains_range(&af.range)
                    && t.range.start.col == af.range.start.col
                {
                    t.filter = af.criteria.clone();
                }
                t
            })
            .collect(),
        _ => sheet.tables.clone(),
    };
    let mut overrides: BTreeMap<CellRef, String> = BTreeMap::new();
    let tables: Vec<(&Table, Vec<String>)> = folded
        .iter()
        .filter(|t| t.range.height() > t.header_row as u32 + t.totals_row as u32 || (t.header_row && t.range.height() > t.totals_row as u32))
        .map(|t| (t, table_columns(t)))
        .collect();
    for (t, cols) in &tables {
        if t.header_row {
            for (i, name) in cols.iter().enumerate() {
                overrides.insert(CellRef::new(t.range.start.row, t.range.start.col + i as u32), name.clone());
            }
        }
    }
    let dynamic: BTreeMap<CellRef, RangeRef> = sheet
        .spill_ranges
        .iter()
        .filter(|(a, r)| {
            !r.is_single() && sheet.cells.get(**a).is_some_and(|c| c.py.is_some() || c.formula.as_ref().is_some_and(|f| f.array.is_none()))
        })
        .map(|(a, r)| (*a, *r))
        .collect();
    let mut extra: BTreeMap<CellRef, Value> = BTreeMap::new();
    for (a, r) in sheet.spill_ranges.iter().filter(|(_, r)| !r.is_single()) {
        for c in r.iter().take(1_000_000) {
            if c != *a
                && let Some(v) = sheet.spill.get(&c)
                && sheet.cells.get(c).is_none_or(|x| x.formula.is_none() && x.value.is_empty())
            {
                extra.insert(c, v.clone());
            }
        }
    }

    let mut part = CraftSheetPart { root: craft_xml::El::new("worksheet"), ..Default::default() };
    // sheetPr
    let fit = sheet.print.fit_to.is_some();
    let summary = !sheet.summary_below || !sheet.summary_right;
    if sheet.tab_color.is_some() || fit || summary {
        let mut pr = craft_xml::El::new("sheetPr");
        if let Some(c) = &sheet.tab_color {
            let xml = format!("<tabColor {}/>", color_attrs(c));
            if let Some(el) = parse_craft_fragment(&xml) {
                pr.push(el);
            }
        }
        if summary {
            let mut outline = craft_xml::El::new("outlinePr");
            if !sheet.summary_below {
                outline.set_attr("summaryBelow", "0");
            }
            if !sheet.summary_right {
                outline.set_attr("summaryRight", "0");
            }
            pr.push(outline);
        }
        if fit {
            pr.push(craft_xml::El::new("pageSetUpPr").with_attr("fitToPage", "1"));
        }
        part.root.push(pr);
    }

    let max_row_outline = sheet.rows.values().map(|r| r.outline).max().unwrap_or(0);
    let max_col_outline = sheet.cols.values().map(|r| r.outline).max().unwrap_or(0);
    let digit = wb.digit_width();
    let default_col_w = ((sheet.default_col_width - gridcraft_model::standard_col_width(8, digit)).abs() > 0.01).then(|| {
        let px = if sheet.default_col_width > 0.0 { sheet.default_col_width.max(1.0) } else { sheet.default_col_width };
        px_to_col_width(px, digit)
    });
    part.features.format = Some(CraftSheetFormat {
        default_col_width: sheet.xlsx_default_col_width.filter(|&width| col_width_to_px(width, digit) == sheet.default_col_width).or(default_col_w),
        default_row_height: Some(px_to_pt(sheet.shown_row_height())),
        custom_height: ((sheet.shown_row_height() - gridcraft_model::DEFAULT_ROW_HEIGHT).abs() > 0.01).then_some(true),
        zero_height: sheet.hidden_row_height.map(|_| true),
        outline_level_row: (max_row_outline > 0).then_some(u32::from(max_row_outline)),
        outline_level_col: (max_col_outline > 0).then_some(u32::from(max_col_outline)),
        ..Default::default()
    });

    part.features.views = vec![build_craft_view(sheet, selected)];
    part.columns = build_craft_cols(sheet, digit, &sid);
    part.merges = written_merges(&sheet.merges).into_iter().map(to_craft_range).collect();

    let rows = write_rows(SheetCellData { workbook: wb, index: si, sheet, overrides: &overrides, extra: &extra, dynamic: &dynamic }, &sid, out);

    let (rules_frag, x14_cf) = build_sheet_rules(sheet, &mut part.features, &mut rels, out);
    push_fragment_kids(&mut part.root, &rules_frag);

    let kept = build_sheet_printing(sheet, &mut part.features.print, &mut rels, out);
    part.features.drawing = write_sheet_drawing_rel(wb, si, sheet, &mut rels, out);
    let (legacy_rid, notes_frag) = write_sheet_notes_frag(sheet, si, &kept, &mut rels, out);
    part.features.legacy_drawing = legacy_rid;

    if !tables.is_empty() {
        let mut used_names: HashSet<String> = HashSet::new();
        for (t, cols) in &tables {
            out.tables += 1;
            out.table_id += 1;
            out.kept.slicers.table_ids.insert(t.id, out.table_id);
            let n = out.tables;
            let name = table_name(&t.name, &mut used_names, out.table_id);
            let filter = table_filter(sheet, t);
            let query = t.query_table.as_ref().map(|q| remap_query_fields(q, t));
            let fields = query.as_deref().map(query_field_ids).unwrap_or_default();
            let xml = table_xml(t, cols, &name, out.table_id, &filter, &fields, out);
            out.part(&format!("xl/tables/table{n}.xml"), Some(CT_TABLE), xml.into_bytes());
            if let Some(query) = query {
                let path = out.kept.claim(&format!("xl/queryTables/queryTable{n}.xml"));
                out.part(&path, Some(CT_QUERY_TABLE), query.into_bytes());
                let mut table_rels = Rels::default();
                table_rels.add("queryTable", &format!("/{path}"));
                out.part(&format!("xl/tables/_rels/table{n}.xml.rels"), None, table_rels.xml().into_bytes());
            }
            part.features.table_parts.push(rels.add("table", &format!("../tables/table{n}.xml")));
        }
    }

    let mut ext_xml = String::new();
    let slicers = crate::passthrough::write_slicers(sheet, &mut rels, out);
    write_sheet_extensions(&mut ext_xml, sheet, &x14_cf, &slicers);
    push_fragment_kids(&mut part.root, &ext_xml);

    let mut xml = spell_out_ranges(String::from_utf8(part.to_xml(rows.outline().as_slice())).unwrap_or_default());
    if !notes_frag.is_empty() {
        let pos = child_after_data(&xml, &["webPublishItems", "tableParts", "extLst"]);
        xml.insert_str(pos, &notes_frag);
    }
    (rows.placed_in(xml), rels)
}

/// Where the first of these children of the sheet starts in `xml`, looking after its cells, or
/// where the sheet ends. One inside another child isn't it: a data bar's rule has its own `extLst`.
fn child_after_data(xml: &str, names: &[&str]) -> usize {
    let end = xml.rfind("</worksheet>").unwrap_or(xml.len());
    let start = ["</sheetData>", "<sheetData/>"].iter().find_map(|t| xml.find(t).map(|p| p + t.len())).unwrap_or(0);
    let (mut at, mut depth) = (start, 0usize);
    while let Some(open) = xml.get(at..end).and_then(|r| r.find('<')).map(|p| at + p) {
        let Some(tag) = xml.get(open + 1..end) else { break };
        // A `>` can stand inside an attribute's value.
        let mut quote = None;
        let close = tag.bytes().position(|b| match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
                false
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                }
                b == b'>'
            }
        });
        let Some(tag) = close.and_then(|c| tag.get(..c)) else { break };
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
        } else {
            let name = tag.split([' ', '/', '\n', '\t', '\r']).next().unwrap_or_default();
            if depth == 0 && names.contains(&name) {
                return open;
            }
            if !tag.ends_with('/') && !tag.starts_with(['!', '?']) {
                depth += 1;
            }
        }
        at = open + 1 + tag.len() + 1;
    }
    end
}

/// The merged areas to write: those of one cell aren't, nor one over another, which Excel takes
/// for damage.
fn written_merges(merges: &[RangeRef]) -> Vec<RangeRef> {
    let all: Vec<(usize, RangeRef)> = merges.iter().copied().filter(|m| !m.is_single()).enumerate().collect();
    let mut order = all.clone();
    order.sort_by_key(|(_, m)| (m.start.row, m.start.col));
    let mut left_out = HashSet::new();
    let (mut open, mut row): (Vec<RangeRef>, u32) = (vec![], 0);
    for (i, m) in order {
        if m.start.row > row {
            row = m.start.row;
            open.retain(|o| o.end.row >= row);
        }
        if open.iter().any(|o| o.intersects(&m)) {
            left_out.insert(i);
        } else {
            open.push(m);
        }
    }
    all.into_iter().filter(|(i, _)| !left_out.contains(i)).map(|(_, m)| m).collect()
}

/// `xml` with the ranges after its cells that name only rows or columns (`ref="1:5"`,
/// `sqref="A:B D4"`) given with their corners, as Excel writes them.
fn spell_out_ranges(xml: String) -> String {
    let full = |r: &str| {
        let (a, b) = r.split_once(':')?;
        let all = |test: fn(&u8) -> bool| !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| test(&c));
        if all(u8::is_ascii_digit) { Some(format!("A{a}:XFD{b}")) } else { all(u8::is_ascii_uppercase).then(|| format!("{a}1:{b}{MAX_ROWS}")) }
    };
    let Some(start) = xml.find("</sheetData>").or_else(|| xml.find("<sheetData/>")) else { return xml };
    let mut out = String::new();
    let (mut copied, mut at) = (0, start);
    // Only inside of tags: a formula may have the same text.
    while let Some(open) = xml.get(at..).and_then(|r| r.find('<')).map(|p| at + p) {
        let Some(close) = xml.get(open..).and_then(|r| r.find('>')).map(|p| open + p) else { break };
        at = close;
        let Some(tag) = xml.get(open..close) else { break };
        let Some(value) = [" ref=\"", " sqref=\""].iter().find_map(|n| tag.find(n).map(|p| open + p + n.len())) else { continue };
        let Some((end, text)) = xml.get(value..close).and_then(|r| Some((value + r.find('"')?, r.split('"').next()?))) else { continue };
        if text.split(' ').any(|r| full(r).is_some()) {
            let ranges: Vec<String> = text.split(' ').map(|r| full(r).unwrap_or_else(|| r.to_string())).collect();
            out.push_str(xml.get(copied..value).unwrap_or_default());
            out.push_str(&ranges.join(" "));
            copied = end;
        }
    }
    if copied == 0 {
        return xml;
    }
    out.push_str(xml.get(copied..).unwrap_or_default());
    out
}

fn build_craft_cols(sheet: &Sheet, digit: u32, sid: &dyn Fn(gridcraft_model::StyleId) -> u32) -> Vec<CraftColumn> {
    let mut cols = Vec::new();
    let mut run: Option<(u32, u32, LineInfo)> = None;
    let push_run = |cols: &mut Vec<CraftColumn>, (a, b, i): (u32, u32, LineInfo)| {
        let width = i.xlsx_width.filter(|&width| i.size == Some(col_width_to_px(width, digit))).unwrap_or_else(|| {
            let w = match i.size {
                Some(sz) => sz,
                None => {
                    if sheet.default_col_width > 0.0 {
                        sheet.default_col_width.max(1.0)
                    } else {
                        sheet.default_col_width
                    }
                }
            };
            px_to_col_width(w, digit)
        });
        cols.push(CraftColumn {
            first: a,
            last: b,
            width: Some(width),
            // As Excel writes them: a width that AutoFit or a number format sized is bestFit too, so
            // it keeps widening when the file is opened again; one set by hand is customWidth only.
            custom_width: i.size.is_some(),
            best_fit: i.size.is_some() && !i.custom,
            hidden: i.hidden,
            outline_level: i.outline.min(7),
            collapsed: i.collapsed,
            style: i.style.map(sid),
        });
    };
    for (&c, info) in &sheet.cols {
        if c >= gridcraft_core::MAX_COLS {
            continue;
        }
        run = match run {
            Some((a, b, i)) if b + 1 == c && i == *info => Some((a, c, i)),
            Some(r) => {
                push_run(&mut cols, r);
                Some((c, c, *info))
            }
            None => Some((c, c, *info)),
        };
    }
    if let Some(r) = run {
        push_run(&mut cols, r);
    }
    cols
}

fn build_craft_view(sheet: &Sheet, selected: bool) -> CraftSheetView {
    let pane = match sheet.freeze {
        Some((rows, cols)) if rows > 0 || cols > 0 => {
            let pane_name = match (rows > 0, cols > 0) {
                (true, true) => "bottomRight",
                (true, false) => "bottomLeft",
                _ => "topRight",
            };
            let top_left = CellRef::new(
                rows.max(sheet.view_top_left.row).min(gridcraft_core::MAX_ROWS - 1),
                cols.max(sheet.view_top_left.col).min(gridcraft_core::MAX_COLS - 1),
            )
            .a1();
            Some(CraftPane {
                x_split: (cols > 0).then_some(f64::from(cols)),
                y_split: (rows > 0).then_some(f64::from(rows)),
                top_left_cell: Some(top_left),
                active_pane: Some(pane_name.to_string()),
                state: Some("frozen".to_string()),
                ..Default::default()
            })
        }
        _ => sheet.split_pane.as_ref().map(|split| CraftPane {
            x_split: split.x,
            y_split: split.y,
            top_left_cell: split.top_left.map(|cell| cell.a1()),
            active_pane: split.active_pane.clone(),
            state: Some("split".to_string()),
            ..Default::default()
        }),
    };
    let selection = CraftSelection {
        pane: pane.as_ref().and_then(|pane| pane.active_pane.clone()),
        active_cell: Some(sheet.view_active.a1()),
        active_cell_id: None,
        sqref: vec![to_craft_range(RangeRef::cell(sheet.view_active))],
        ..Default::default()
    };
    use gridcraft_model::SheetViewMode::{Normal, PageBreakPreview, PageLayout};
    let saved_zoom = |mode| {
        let remembered = sheet.view_zooms.get(mode);
        let zoom = if mode == sheet.view && (remembered.is_some() || (mode == Normal && sheet.zoom != 100)) { Some(sheet.zoom) } else { remembered };
        zoom.filter(|z| (10..=400).contains(z)).map(u32::from)
    };
    CraftSheetView {
        tab_selected: selected.then_some(true),
        show_grid_lines: (!sheet.show_gridlines).then_some(false),
        show_row_col_headers: (!sheet.show_headings).then_some(false),
        show_formulas: sheet.show_formulas.then_some(true),
        show_zeros: (!sheet.show_zeros).then_some(false),
        show_outline_symbols: (!sheet.show_outline_symbols).then_some(false),
        right_to_left: sheet.right_to_left.then_some(true),
        view: (sheet.view != gridcraft_model::SheetViewMode::Normal).then(|| sheet.view.as_str().to_string()),
        zoom_scale: (sheet.zoom != 100 && (10..=400).contains(&sheet.zoom)).then_some(u32::from(sheet.zoom)),
        zoom_scale_normal: saved_zoom(Normal),
        zoom_scale_page_layout_view: saved_zoom(PageLayout),
        zoom_scale_sheet_layout_view: saved_zoom(PageBreakPreview),
        top_left_cell: (sheet.view_top_left != CellRef::default() && sheet.freeze.is_none()).then(|| sheet.view_top_left.a1()),
        workbook_view_id: Some(0),
        pane,
        selections: vec![selection],
        ..Default::default()
    }
}

struct CellWriteInput<'a> {
    reference: CellRef,
    cell: Option<&'a Cell>,
    picture: Option<&'a std::sync::Arc<gridcraft_model::CellPicture>>,
    header_override: Option<&'a String>,
    spill_value: Option<&'a Value>,
    dynamic_range: Option<&'a RangeRef>,
}

fn write_sparkline_axis(s: &mut String, attribute: &str, manual: &str, axis: Option<SparklineAxis>) {
    let kind = match axis {
        Some(SparklineAxis::Individual) => "individual",
        Some(SparklineAxis::Group) => "group",
        Some(SparklineAxis::Custom(bound)) => {
            if let Some(value) = bound.filter(|value| value.is_finite()) {
                let _ = write!(s, r#" {manual}="{}""#, num(value));
            }
            "custom"
        }
        None => return,
    };
    let _ = write!(s, r#" {attribute}="{kind}""#);
}

fn write_sparkline_groups(s: &mut String, sheet: &Sheet) {
    let mut groups: BTreeMap<usize, Vec<&Sparkline>> = BTreeMap::new();
    for member in &sheet.sparklines {
        if let Some(settings) = member.group {
            groups.entry(settings.id).or_default().push(member);
        }
    }
    // Emit each group where its first surviving member occurs. Ungrouped sparklines stream
    // through the existing singleton path without building one vector per sparkline.
    for member in &sheet.sparklines {
        if let Some(settings) = member.group {
            if let Some(members) = groups.remove(&settings.id) {
                write_sparkline_group(s, sheet, member, &members);
            }
        } else {
            write_sparkline_group(s, sheet, member, std::slice::from_ref(&member));
        }
    }
}

fn write_sparkline_group(s: &mut String, sheet: &Sheet, first: &Sparkline, members: &[&Sparkline]) {
    let ty = match first.kind {
        SparklineKind::Line => "",
        SparklineKind::Column => r#" type="column""#,
        SparklineKind::WinLoss => r#" type="stacked""#,
    };
    s.push_str("<x14:sparklineGroup");
    if let Some(settings) = first.group {
        write_sparkline_axis(s, "minAxisType", "manualMin", settings.minimum);
        write_sparkline_axis(s, "maxAxisType", "manualMax", settings.maximum);
        if let Some(empty) = settings.empty {
            let value = match empty {
                SparklineEmpty::Gap => "gap",
                SparklineEmpty::Zero => "zero",
                SparklineEmpty::Span => "span",
            };
            let _ = write!(s, r#" displayEmptyCellsAs="{value}""#);
        }
        if let Some(hidden) = settings.display_hidden {
            let _ = write!(s, r#" displayHidden="{}""#, u8::from(hidden));
        }
    } else {
        s.push_str(r#" displayEmptyCellsAs="gap""#);
    }
    s.push_str(ty);
    if first.markers {
        s.push_str(r#" markers="1""#);
    }
    let color = if first.color == Color::Auto { r#"rgb="FF376092""#.to_string() } else { color_attrs(&first.color) };
    let _ = write!(s, "><x14:colorSeries {color}/><x14:sparklines>");
    for member in members {
        let src = if member.source.contains('!') {
            member.source.clone()
        } else {
            format!("{}!{}", gridcraft_formula::quote_sheet(&sheet.name), member.source)
        };
        let _ = write!(s, "<x14:sparkline><xm:f>{}</xm:f><xm:sqref>{}</xm:sqref></x14:sparkline>", esc(&src), member.cell.a1());
    }
    s.push_str("</x14:sparklines></x14:sparklineGroup>");
}

fn write_sheet_extensions(s: &mut String, sheet: &Sheet, x14_cf: &str, slicers: &str) {
    // Excel 2010 extensions: conditional formats, then sparklines.
    let has_kept_exts = !crate::extlist::sheet_exts(sheet, "").is_empty();
    let has_exts = !x14_cf.is_empty() || !sheet.sparklines.is_empty() || !slicers.is_empty() || has_kept_exts;
    if has_exts {
        s.push_str("<extLst>");
    }
    let exts_start = s.len();
    if !x14_cf.is_empty() {
        let _ = write!(s, "<ext uri=\"{EXT_X14_CF}\" xmlns:x14=\"{X14_NS}\"><x14:conditionalFormattings>{x14_cf}</x14:conditionalFormattings></ext>");
    }
    if !sheet.sparklines.is_empty() {
        let _ = write!(s, "<ext uri=\"{{05C60535-1F16-4fd2-B633-F4F36F0B64E0}}\" xmlns:x14=\"{X14_NS}\"><x14:sparklineGroups xmlns:xm=\"{XM_NS}\">");
        write_sparkline_groups(s, sheet);
        s.push_str("</x14:sparklineGroups></ext>");
    }
    s.push_str(slicers);
    if has_exts {
        // Only a sheet with kept extensions scans what was just written for their URIs.
        if has_kept_exts {
            let kept_exts = crate::extlist::sheet_exts(sheet, s.get(exts_start..).unwrap_or(""));
            s.push_str(&kept_exts);
        }
        s.push_str("</extLst>");
    }
}

fn write_sheet_notes_frag(
    sheet: &Sheet,
    si: usize,
    kept: &crate::passthrough::SheetKept<'_>,
    rels: &mut Rels,
    out: &mut Out,
) -> (Option<String>, String) {
    let mut controls = String::new();
    let written = crate::controls::count(sheet);
    let legacy_rid = if !sheet.comments.is_empty() || written > 0 {
        let shapes = (sheet.comments.len() as u64).saturating_add(written as u64);
        let blocks = u32::try_from(shapes.saturating_add(1).div_ceil(1024)).unwrap_or(u32::MAX).max(1);
        let first = out.kept.notes_block(out.vml_block.saturating_add(1));
        out.vml_block = out.vml_block.saturating_add(blocks);
        let idmap = (first..first.saturating_add(blocks)).map(|b| b.to_string()).collect::<Vec<_>>().join(",");
        let base = kept.shape_base().unwrap_or(u64::from(first) * 1024);
        let notes = sheet.comments.len() as u64;
        let mut control_shapes = String::new();
        if written > 0 {
            let w = crate::controls::write(out, rels, sheet, |i| base + 1 + notes + i as u64);
            controls = w.entries;
            control_shapes = format!("{}{}", crate::controls::SHAPETYPE, w.vml);
        }
        if !sheet.comments.is_empty() {
            out.comments += 1;
            let n = out.comments;
            let ids = thread_ids(sheet, si);
            out.part(&format!("xl/comments{n}.xml"), Some(CT_COMMENTS), comments_xml(sheet, &ids).into_bytes());
            if !ids.is_empty() {
                let x = threaded_xml(sheet, &ids, &mut out.persons);
                out.part(&format!("xl/threadedComments/threadedComment{n}.xml"), Some(CT_THREADED_COMMENTS), x.into_bytes());
                rels.add_uri(REL_THREADED_COMMENT, &format!("../threadedComments/threadedComment{n}.xml"));
            }
            rels.add("comments", &format!("../comments{n}.xml"));
        }
        out.vmls += 1;
        let v = out.vmls;
        out.default_type("vml", "application/vnd.openxmlformats-officedocument.vmlDrawing");
        let vml_name = format!("xl/drawings/vmlDrawing{v}.vml");
        let vml = kept.notes_vml(vml_xml(sheet, &idmap, base, &control_shapes), &vml_name, out);
        out.part(&vml_name, None, vml.into_bytes());
        Some(rels.add("vmlDrawing", &format!("../drawings/vmlDrawing{v}.vml")))
    } else {
        kept.lone_vml(rels, out)
    };
    (legacy_rid, kept.elements(&controls))
}

fn write_sheet_drawing_rel(wb: &Workbook, si: usize, sheet: &Sheet, rels: &mut Rels, out: &mut Out) -> Option<String> {
    let groups = sheet.preserved.as_deref().and_then(|p| p.drawing.as_deref());
    if sheet.images.is_empty() && sheet.charts.is_empty() && sheet.shapes.is_empty() && groups.is_none() {
        return None;
    }
    out.drawings += 1;
    let dn = out.drawings;
    let mut drels = Rels::default();
    let mut objs: Vec<Obj<'_>> = vec![];
    for img in &sheet.images {
        if img.data.is_empty() {
            continue;
        }
        let ext = image_ext(&img.mime, &img.data);
        out.default_type(ext, image_content_type(ext));
        let file = out.image_part(ext, &img.data);
        let rid = drels.add("image", &format!("../media/{file}"));
        objs.push(Obj::Image(img, rid));
    }
    for ch in &sheet.charts {
        out.charts += 1;
        let rid = if crate::chartex::is_chartex(ch.kind) {
            let n = out.charts;
            if let Some(k) = crate::passthrough::kept_chartex(wb, si, sheet, ch) {
                // The part it was read from, with what the model doesn't hold.
                let rid = crate::passthrough::write_kept_chart(&k, &format!("xl/charts/chartEx{n}.xml"), &mut drels, out);
                objs.push(Obj::Chart(ch, rid));
                continue;
            }
            let xml = crate::chartex::write_chartex(wb, si, ch, &mut out.chart_names);
            out.part(&format!("xl/charts/chartEx{n}.xml"), Some(crate::chartex::CT_CHARTEX), xml.into_bytes());
            out.part(&format!("xl/charts/style{n}.xml"), Some(crate::chartex::CT_STYLE), crate::chartex::style_xml().into_bytes());
            out.part(&format!("xl/charts/colors{n}.xml"), Some(crate::chartex::CT_COLORS), crate::chartex::colors_xml().into_bytes());
            let mut crels = Rels::default();
            crels.add_uri(crate::chartex::REL_STYLE, &format!("style{n}.xml"));
            crels.add_uri(crate::chartex::REL_COLORS, &format!("colors{n}.xml"));
            out.part(&format!("xl/charts/_rels/chartEx{n}.xml.rels"), None, crels.xml().into_bytes());
            drels.add_uri(crate::chartex::REL_CHARTEX, &format!("../charts/chartEx{n}.xml"))
        } else {
            let name = format!("xl/charts/chart{}.xml", out.charts);
            match crate::passthrough::kept_chart(wb, si, sheet, ch, &mut out.kept) {
                // The part it was read from, with what the model doesn't hold.
                Some(k) => crate::passthrough::write_kept_chart(&k, &name, &mut drels, out),
                None => {
                    out.part(&name, Some(CT_CHART), crate::chart::write_chart(wb, si, ch, &out.book_name).into_bytes());
                    drels.add("chart", &format!("../charts/chart{}.xml", out.charts))
                }
            }
        };
        objs.push(Obj::Chart(ch, rid));
    }
    for sh in &sheet.shapes {
        objs.push(Obj::Shape(sh));
    }
    let written = groups.map(|d| crate::passthrough::write_groups(sheet, d, &mut drels, out)).unwrap_or_default();
    let (objs, groups) = stack(sheet, objs, written);
    let kept = objs
        .iter()
        .map(|o| match o {
            Obj::Shape(sh) => crate::drawing::Kept::shape(sh, &mut drels),
            Obj::Image(img, _) => crate::drawing::Kept::picture(img, &mut drels),
            Obj::Chart(..) => None,
        })
        .collect();
    let xml = crate::drawing::write_drawing(sheet, &wb.theme, &objs, kept, groups);
    out.part(&format!("xl/drawings/drawing{dn}.xml"), Some(CT_DRAWING), xml.into_bytes());
    if !drels.is_empty() {
        out.part(&format!("xl/drawings/_rels/drawing{dn}.xml.rels"), None, drels.xml().into_bytes());
    }
    Some(rels.add("drawing", &format!("../drawings/drawing{dn}.xml")))
}

/// The objects of a drawing from the lowest to the topmost, and the groups, by their element, with
/// the number of objects below each.
fn stack<'a>(sheet: &Sheet, objs: Vec<Obj<'a>>, mut groups: Vec<(usize, String)>) -> (Vec<Obj<'a>>, Vec<(usize, String)>) {
    let id = |o: &Obj<'_>| match o {
        Obj::Shape(o) => o.id,
        Obj::Image(o, _) => o.id,
        Obj::Chart(o, _) => o.id,
    };
    let mut ranks = std::collections::HashMap::new();
    let mut elements = std::collections::HashMap::new();
    for (rank, at) in sheet.stacked().into_iter().enumerate() {
        let id = match at {
            StackedAt::Image(i) => sheet.images.get(i).map(|o| o.id),
            StackedAt::Shape(i) => sheet.shapes.get(i).map(|o| o.id),
            StackedAt::Chart(i) => sheet.charts.get(i).map(|o| o.id),
            StackedAt::Kept(i) => {
                elements.extend(sheet.kept_objects.get(i).map(|o| (o.element, rank)));
                None
            }
        };
        ranks.extend(id.map(|id| (id, rank)));
    }
    let mut objs: Vec<(usize, Obj<'a>)> = objs.into_iter().map(|o| (ranks.get(&id(&o)).copied().unwrap_or(usize::MAX), o)).collect();
    objs.sort_by_key(|(rank, _)| *rank);
    let place = |element: &usize| elements.get(element).copied().unwrap_or(0);
    groups.sort_by_key(|(element, _)| place(element));
    let groups = groups.into_iter().map(|(element, xml)| (objs.partition_point(|(rank, _)| *rank < place(&element)), xml)).collect();
    (objs.into_iter().map(|(_, o)| o).collect(), groups)
}

fn build_sheet_printing<'a>(sheet: &'a Sheet, print: &mut CraftPrint, rels: &mut Rels, out: &mut Out) -> crate::passthrough::SheetKept<'a> {
    let p = &sheet.print;
    if p.gridlines || p.headings || p.center_h || p.center_v {
        print.options = Some(CraftPrintOptions {
            horizontal_centered: p.center_h.then_some(true),
            vertical_centered: p.center_v.then_some(true),
            headings: p.headings.then_some(true),
            grid_lines: p.gridlines.then_some(true),
            grid_lines_set: None,
            ..Default::default()
        });
    }
    let kept = crate::passthrough::SheetKept::write(sheet, rels, out);
    let m = |i: usize| {
        let inches = p.margins.get(i).copied().unwrap_or(0.75);
        inches.to_string().parse::<f64>().unwrap_or(f64::from(inches))
    };
    print.margins = Some(CraftMargins {
        left: Some(m(0)),
        right: Some(m(1)),
        top: Some(m(2)),
        bottom: Some(m(3)),
        header: Some(m(4)),
        footer: Some(m(5)),
        ..Default::default()
    });
    let setup = CraftPageSetup {
        // Letter is what a `pageSetup` without a paper means; 0 is the printer's.
        paper_size: if p.paper.is_empty() { Some(0) } else { paper_id(&p.paper).filter(|&id| id != 1) },
        cell_comments: p.note_print_mode.map(|mode| mode.id().into()),
        paper_width: (paper_id(&p.paper).is_none()).then(|| gridcraft_model::paper::size_pt(&p.paper).map(|(w, _)| format!("{w}pt"))).flatten(),
        paper_height: (paper_id(&p.paper).is_none()).then(|| gridcraft_model::paper::size_pt(&p.paper).map(|(_, h)| format!("{h}pt"))).flatten(),
        scale: (p.scale != 100 && (10..=400).contains(&p.scale)).then_some(u32::from(p.scale)),
        first_page_number: p.first_page_number,
        fit_to_width: p.fit_to.map(|(w, _)| u32::from(w)),
        fit_to_height: p.fit_to.map(|(_, h)| u32::from(h)),
        black_and_white: p.black_and_white,
        page_order: (p.page_order != PageOrder::DownThenOver).then(|| p.page_order.id().to_string()),
        orientation: Some(if p.orientation == Orientation::Landscape { "landscape" } else { "portrait" }.to_string()),
        draft: p.draft.then_some(true),
        use_first_page_number: p.first_page_number.map(|_| true),
        errors: p.error_print_mode.map(|mode| mode.id().into()),
        rel_id: kept.page_setup_id().map(str::to_string),
        ..Default::default()
    };
    // A sheet that states no paper and nothing else has no `pageSetup`, which would mean Letter.
    let nothing = CraftPageSetup { paper_size: Some(0), orientation: Some("portrait".into()), ..Default::default() };
    print.setup = (setup != nothing).then_some(setup);
    if p.has_header_footer() || p.different_first || p.different_odd_even || !p.hf_scale_with_doc || !p.hf_align_with_margins {
        let opt = |t: &String| (!t.is_empty()).then(|| t.clone());
        print.header_footer = Some(CraftHf {
            different_odd_even: p.different_odd_even.then_some(true),
            different_first: p.different_first.then_some(true),
            scale_with_doc: (!p.hf_scale_with_doc).then_some(false),
            align_with_margins: (!p.hf_align_with_margins).then_some(false),
            odd_header: opt(&p.header),
            odd_footer: opt(&p.footer),
            even_header: opt(&p.even_header),
            even_footer: opt(&p.even_footer),
            first_header: opt(&p.first_header),
            first_footer: opt(&p.first_footer),
            ..Default::default()
        });
    }
    let to_breaks = |list: &[u32], max: u32| {
        list.iter().copied().filter(|&b| b > 0).map(|id| CraftBreak { id: Some(id), max: Some(max), man: Some(true), ..Default::default() }).collect()
    };
    print.row_breaks = to_breaks(&p.row_breaks, 16383);
    print.col_breaks = to_breaks(&p.col_breaks, 1048575);
    kept
}

fn build_sheet_rules(sheet: &Sheet, features: &mut CraftFeatures, rels: &mut Rels, out: &mut Out) -> (String, String) {
    let mut frag = String::new();
    if let Some(p) = &sheet.protection {
        frag.push_str("<sheetProtection sheet=\"1\"");
        if !p.edit_objects {
            frag.push_str(" objects=\"1\"");
        }
        if !p.edit_scenarios {
            frag.push_str(" scenarios=\"1\"");
        }
        for (attr, allowed) in [
            ("formatCells", p.format_cells),
            ("formatColumns", p.format_columns),
            ("formatRows", p.format_rows),
            ("insertHyperlinks", p.insert_hyperlinks),
            ("insertColumns", p.insert_columns),
            ("insertRows", p.insert_rows),
            ("deleteColumns", p.delete_columns),
            ("deleteRows", p.delete_rows),
            ("sort", p.sort),
            ("autoFilter", p.autofilter),
        ] {
            if allowed {
                let _ = write!(frag, " {attr}=\"0\"");
            }
        }
        if !p.select_locked {
            frag.push_str(" selectLockedCells=\"1\"");
        }
        if !p.select_unlocked {
            frag.push_str(" selectUnlockedCells=\"1\"");
        }
        if let Some(h) = &p.password {
            frag.push_str(&password_attrs(h, ""));
        }
        frag.push_str("/>");
    }
    frag.push_str(&protected_ranges_xml(sheet));
    if let Some(af) = &sheet.autofilter
        && !sheet.tables.iter().any(|t| t.range.intersects(&af.range))
    {
        frag.push_str(&autofilter_xml(af.range, &af.criteria, out));
    }

    let mut order: Vec<usize> = (0..sheet.cond_formats.len()).collect();
    order.sort_by_key(|&i| sheet.cond_formats.get(i).map(|c| c.priority).unwrap_or(0));
    let mut prio = vec![0u32; sheet.cond_formats.len()];
    for (rank, &i) in order.iter().enumerate() {
        if let Some(p) = prio.get_mut(i) {
            *p = rank as u32 + 1;
        }
    }
    let mut x14_cf = String::new();
    for (i, cf) in sheet.cond_formats.iter().enumerate() {
        if cf.ranges.is_empty() {
            continue;
        }
        let priority = prio.get(i).copied().unwrap_or(1);
        let x14 = match x14_cf_rule_xml(cf, &sheet.name, priority, out) {
            Some(rule) => Some(rule),
            None => {
                let xml =
                    format!("<conditionalFormatting sqref=\"{}\">{}</conditionalFormatting>", sqref(&cf.ranges), cf_rule_xml(cf, priority, out));
                if let Some(el) = parse_craft_fragment(&xml) {
                    features.conditional_formats.push(CraftCf::read(&el));
                }
                solid_bar_x14(cf, priority)
            }
        };
        if let Some(rule) = x14 {
            let _ = write!(
                x14_cf,
                "<x14:conditionalFormatting xmlns:xm=\"{XM_NS}\">{rule}<xm:sqref>{}</xm:sqref></x14:conditionalFormatting>",
                sqref(&cf.ranges)
            );
        }
    }
    let vals: Vec<&Validation> = sheet.validations.iter().filter(|v| !v.ranges.is_empty() && !list_too_long(v)).collect();
    if !vals.is_empty() {
        let items = vals.iter().filter_map(|v| parse_craft_fragment(&validation_xml(v)).map(|el| craft_xlsx::DataValidation::read(&el))).collect();
        features.validations = Some(CraftDvs { items, ..Default::default() });
    }
    for (range, h) in hyperlink_ranges(&sheet.hyperlinks) {
        let t = h.target.trim();
        if t.is_empty() {
            continue;
        }
        let external = h.external
            || t.contains("://")
            || t.to_ascii_lowercase().starts_with("mailto:")
            || t.starts_with("\\\\")
            || t.to_ascii_lowercase().starts_with("file:");
        let (rel_id, location, display, url) = if external {
            // As it is, with the space or the lone `#` that some end in.
            let t = h.target.as_str();
            let (u, loc) = match t.split_once('#') {
                Some((u, l)) if !u.is_empty() && !l.is_empty() => (u, Some(l.to_string())),
                _ => (t, None),
            };
            let id = rels.add_external("hyperlink", u);
            (Some(id), loc, None, Some(u.to_string()))
        } else {
            let loc = t.trim_start_matches('#').to_string();
            (None, Some(loc.clone()), Some(loc), None)
        };
        features.hyperlinks.push(CraftHyperlink {
            rel_id,
            location,
            tooltip: h.tooltip.clone(),
            display,
            range: to_craft_range(range),
            url,
            ..Default::default()
        });
    }
    (frag, x14_cf)
}

/// The links by the ranges of cells that share one, as files hold them: a link over a whole row is
/// one of its 16,384 cells in the model, and Excel takes no more than 65,530 links on a sheet.
fn hyperlink_ranges<'a>(links: &'a BTreeMap<CellRef, Hyperlink>) -> Vec<(RangeRef, &'a Hyperlink)> {
    let mut out: Vec<(RangeRef, &'a Hyperlink)> = Vec::new();
    // The runs of the row above, by their first column, and those of this one.
    let mut above: HashMap<u32, usize> = HashMap::new();
    let mut row: Vec<(RangeRef, &'a Hyperlink)> = Vec::new();
    let mut flush = |row: &mut Vec<(RangeRef, &'a Hyperlink)>| {
        let mut runs = HashMap::new();
        for (run, link) in row.drain(..) {
            let i = above
                .get(&run.start.col)
                .copied()
                .filter(|&i| out.get(i).is_some_and(|(r, l)| r.end.row + 1 == run.start.row && r.end.col == run.end.col && *l == link));
            let i = match i.and_then(|i| Some((i, out.get_mut(i)?))) {
                Some((i, (range, _))) => {
                    range.end = run.end;
                    i
                }
                None => {
                    out.push((run, link));
                    out.len() - 1
                }
            };
            runs.insert(run.start.col, i);
        }
        above = runs;
    };
    for (c, link) in links {
        match row.last_mut() {
            Some((run, l)) if run.end.row == c.row && run.end.col + 1 == c.col && *l == link => run.end = *c,
            last => {
                if last.is_some_and(|(run, _)| run.end.row != c.row) {
                    flush(&mut row);
                }
                row.push((RangeRef::cell(*c), link));
            }
        }
    }
    flush(&mut row);
    out
}

struct SheetCellData<'a> {
    workbook: &'a Workbook,
    index: usize,
    sheet: &'a Sheet,
    overrides: &'a BTreeMap<CellRef, String>,
    extra: &'a BTreeMap<CellRef, Value>,
    dynamic: &'a BTreeMap<CellRef, RangeRef>,
}

/// How many cells are turned into XML at a time.
const CELLS_AT_ONCE: usize = 8192;

/// The rows of a sheet, already as XML. They are written a few at a time: the cells of a long sheet
/// take many times more memory as [`CraftRow`]s than as text.
#[derive(Default)]
struct RowsXml {
    xml: String,
    any: bool,
    /// The first row and column, and the last ones, that have a cell.
    used: Option<(CraftCellRef, CraftCellRef)>,
}

impl RowsXml {
    fn push(&mut self, rows: &[CraftRow]) {
        if rows.is_empty() {
            return;
        }
        self.any = true;
        for at in rows.iter().flat_map(|r| &r.cells).map(|c| c.at) {
            let (lo, hi) = self.used.unwrap_or((at, at));
            self.used = Some((CraftCellRef::new(lo.row.min(at.row), lo.col.min(at.col)), CraftCellRef::new(hi.row.max(at.row), hi.col.max(at.col))));
        }
        let sheet = CraftSheetPart { root: craft_xml::El::new("worksheet"), ..Default::default() };
        let xml = String::from_utf8(sheet.to_xml(rows)).unwrap_or_default();
        self.xml.push_str(rows_within(&xml).and_then(|r| xml.get(r)).unwrap_or_default());
    }

    /// A row that reaches as far as these do, for a sheet to be written around them.
    fn outline(&self) -> Vec<CraftRow> {
        let corners = self.used.iter().flat_map(|(lo, hi)| [*lo, *hi]);
        let cells = corners.map(|at| CraftCell { at, ..Default::default() }).collect();
        self.any.then(|| CraftRow { cells, ..Default::default() }).into_iter().collect()
    }

    /// `sheet`, written around [`RowsXml::outline`], with the rows in its place.
    fn placed_in(self, sheet: String) -> String {
        let Some(place) = rows_within(&sheet).filter(|_| self.any) else { return sheet };
        let (head, tail) = (sheet.get(..place.start).unwrap_or_default(), sheet.get(place.end..).unwrap_or_default());
        // In the text there is: a long sheet is not held twice.
        let mut xml = self.xml;
        xml.reserve_exact(head.len() + tail.len());
        xml.insert_str(0, head);
        xml.push_str(tail);
        xml
    }
}

/// Where the rows of a sheet's XML are.
fn rows_within(xml: &str) -> Option<std::ops::Range<usize>> {
    const OPEN: &str = "<sheetData>";
    let start = xml.find(OPEN)? + OPEN.len();
    let end = start + xml.get(start..)?.find("</sheetData>")?;
    Some(start..end)
}

fn write_rows(data: SheetCellData<'_>, sid: &dyn Fn(gridcraft_model::StyleId) -> u32, out: &mut Out) -> RowsXml {
    let SheetCellData { workbook, index, sheet, overrides, extra, dynamic } = data;
    let mut keys: Vec<(CellRef, Option<&Cell>)> = Vec::with_capacity(sheet.cells.len());
    keys.extend(sheet.cells.iter().map(|(c, cell)| (c, Some(cell))));
    if !sheet.cell_pictures.is_empty() || !extra.is_empty() || !overrides.is_empty() || !keys.is_sorted_by_key(|(c, _)| *c) {
        let mut all: BTreeSet<CellRef> = keys.iter().map(|(c, _)| *c).collect();
        all.extend(sheet.cell_pictures.keys().copied());
        all.extend(extra.keys().copied());
        all.extend(overrides.keys().copied());
        keys = all.into_iter().map(|c| (c, sheet.cells.get(c))).collect();
    }
    let mut written = RowsXml::default();
    let (mut rows, mut waiting) = (Vec::new(), 0);
    let to_fit: Option<BTreeSet<u32>> = sheet.rows_to_fit.as_ref().map(|rows| rows.iter().copied().collect());
    let mut row_infos = sheet.rows.iter().peekable();
    let mut next = 0;
    loop {
        let cell_row = keys.get(next).map(|(cell, _)| cell.row);
        let info_row = row_infos.peek().map(|(row, _)| **row);
        let row = match (cell_row, info_row) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let info = match row_infos.next_if(|(entry_row, _)| **entry_row == row) {
            Some((_, info)) => *info,
            None => LineInfo::default(),
        };
        let first = next;
        while keys.get(next).is_some_and(|(cell, _)| cell.row == row) {
            next += 1;
        }
        let cells = keys.get(first..next).unwrap_or_default();
        if cells.is_empty() && info == LineInfo::default() {
            continue;
        }
        let mut craft_cells = Vec::with_capacity(cells.len());
        for &(cell_ref, mut cell) in cells {
            let ov = overrides.get(&cell_ref);
            let ex = extra.get(&cell_ref);
            let mut legacy_cell = None;
            let array = dynamic.get(&cell_ref).copied().or_else(|| {
                let f = cell?.formula.as_ref().filter(|f| f.array.is_none())?;
                if f.dynamic {
                    return Some(RangeRef::cell(cell_ref));
                }
                match crate::array_formula::export(workbook, index, cell_ref, f, out.functions, &mut out.names) {
                    crate::array_formula::Export::Unchanged => None,
                    crate::array_formula::Export::Dynamic => Some(RangeRef::cell(cell_ref)),
                    crate::array_formula::Export::Legacy(e) => {
                        legacy_cell = cell.map(|x| Cell { formula: Some(std::sync::Arc::new(Formula::from_expr(e))), ..x.clone() });
                        None
                    }
                }
            });
            if legacy_cell.is_some() {
                cell = legacy_cell.as_ref();
            }
            craft_cells.push(build_craft_cell(
                CellWriteInput {
                    reference: cell_ref,
                    cell,
                    picture: sheet.cell_pictures.get(&cell_ref),
                    header_override: ov,
                    spill_value: ex,
                    dynamic_range: array.as_ref(),
                },
                sid,
                out,
            ));
        }
        // Where the sheet hides the rows that say nothing, so is this one unless it has a height.
        let hidden = info.hidden || sheet.hidden_row_height.is_some() && info.size.is_none();
        // A row with cells and no height is fitted to its text by whoever opens the file. This one
        // has the height it shows, unless it still waits to be fitted here.
        let shown = !cells.is_empty() && !hidden && to_fit.as_ref().is_some_and(|rows| !rows.contains(&row));
        rows.push(CraftRow {
            index: row,
            height: info.size.or(shown.then_some(sheet.default_row_height)).map(px_to_pt),
            custom_height: info.size.is_some() && info.custom,
            hidden,
            outline_level: info.outline.min(7),
            collapsed: info.collapsed,
            style: info.style.map(sid),
            cells: craft_cells,
            attrs: Vec::new(),
        });
        // A row with nothing in it also takes its place.
        waiting += cells.len() + 1;
        if waiting >= CELLS_AT_ONCE {
            written.push(&rows);
            rows.clear();
            waiting = 0;
        }
    }
    written.push(&rows);
    written
}

fn build_craft_cell(input: CellWriteInput<'_>, sid: &dyn Fn(gridcraft_model::StyleId) -> u32, out: &mut Out) -> CraftCell {
    let CellWriteInput { reference: c, cell, picture, header_override: ov, spill_value: extra, dynamic_range: dynamic } = input;
    let style = cell.map(|x| sid(x.style)).unwrap_or(0);
    let at = to_craft_cell_ref(c);
    if let Some(picture) = picture {
        let vm = out.cell_pictures.index(picture);
        return CraftCell { at, style, value: CraftValue::Error(CraftCellError::Value), value_metadata: Some(vm), ..Default::default() };
    }
    let formula = if ov.is_some() { None } else { cell.and_then(|x| x.formula.as_ref()) };
    let py_text = if ov.is_some() || formula.is_some() {
        None
    } else {
        cell.and_then(|x| x.py.as_ref()).map(|p| {
            out.python_scripts.push(p.code.clone());
            crate::python_part::file_formula(out.python_scripts.len().saturating_sub(1), p.object)
        })
    };
    let value: Value = match (ov, extra) {
        (Some(t), _) => Value::text(t.as_str()),
        (None, Some(v)) => v.clone(),
        _ => cell.map(|x| x.value.scalar()).unwrap_or(Value::Empty),
    };
    let value = match value {
        Value::Array(a) => a.get(0, 0).cloned().unwrap_or(Value::Empty),
        v => v,
    };
    let value = match value {
        Value::Error(CellError::Circ) => Value::Number(0.0),
        Value::Error(CellError::Spill | CellError::Calc | CellError::Python | CellError::Busy | CellError::Timeout | CellError::Blocked) => {
            Value::Error(CellError::Value)
        }
        v => v,
    };
    let own = formula.filter(|f| f.dynamic && f.array.is_none()).map(|_| RangeRef::cell(c));
    let dynamic = dynamic.or(own.as_ref());
    let cell_metadata = if dynamic.is_some() && (formula.is_some_and(|f| f.array.is_none()) || py_text.is_some()) {
        out.dynamic_arrays = true;
        Some(1)
    } else {
        None
    };
    let text = formula.map(|f| crate::fmla::to_file(f)).or(py_text);
    if let Some(text) = text {
        let (kind, range) = match (formula.and_then(|f| f.array), dynamic) {
            (Some(r), _) => (CraftFormulaKind::Array, Some(to_craft_range(r))),
            (None, Some(r)) => (CraftFormulaKind::Array, Some(to_craft_range(*r))),
            _ => (CraftFormulaKind::Normal, None),
        };
        let craft_val = match &value {
            Value::Number(n) => CraftValue::Number(*n),
            Value::Text(t) => CraftValue::Text(t.as_ref().into()),
            Value::Bool(b) => CraftValue::Bool(*b),
            Value::Error(e) => CraftValue::Error(to_craft_error(*e)),
            _ => {
                out.needs_calc = true;
                CraftValue::Empty
            }
        };
        return CraftCell {
            at,
            style,
            value: craft_val,
            formula: Some(CraftFormula { kind, text, shared_index: None, range, attrs: Vec::new() }),
            value_metadata: None,
            cell_metadata,
            phonetic: false,
        };
    }
    let craft_val = match &value {
        Value::Empty | Value::Array(_) => CraftValue::Empty,
        Value::Number(n) => CraftValue::Number(*n),
        Value::Text(t) if extra.is_some() => CraftValue::Text(t.as_ref().into()),
        Value::Text(t) => CraftValue::Shared(match cell.and_then(|x| x.rich_text()).filter(|r| *r.text == **t) {
            Some(rich) => out.sst.index_rich(rich),
            None => out.sst.index(t),
        }),
        Value::Bool(b) => CraftValue::Bool(*b),
        Value::Error(e) => CraftValue::Error(to_craft_error(*e)),
    };
    CraftCell { at, style, value: craft_val, ..Default::default() }
}

const X14_NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
const XM_NS: &str = "http://schemas.microsoft.com/office/excel/2006/main";

/// The box a note made here gets: two columns right of its cell, four rows tall, 108 x 59.25 pt.
/// A box read from a file that equals it is kept as `None`, so a note's model survives a save.
pub(crate) const DEFAULT_NOTE_BOX: NoteBox = NoteBox {
    from: NoteCorner { col: 1, col_px: 15, row: 0, row_px: 2 },
    to: NoteCorner { col: 3, col_px: 15, row: 4, row_px: 16 },
    size_pt: Some(DEFAULT_NOTE_SIZE_PT),
};
const DEFAULT_NOTE_SIZE_PT: (f64, f64) = (108.0, 59.25);
