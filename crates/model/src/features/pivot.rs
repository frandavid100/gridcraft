use gridcraft_core::Value;

use super::{CellRef, RangeRef};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- pivot tables

/// How a PivotTable lays out its row fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotLayout {
    /// All row fields in one column, inner items indented ("Row Labels" header).
    #[default]
    Compact,
    /// One column per row field; each item on its own row.
    Outline,
    /// One column per row field; inner items start on their parent's row, totals below.
    Tabular,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotSort {
    #[default]
    Asc,
    Desc,
    /// Source order (first appearance).
    None,
}

/// Grouping of a date field (values are date serials).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotDateGroup {
    #[default]
    None,
    Years,
    Quarters,
    Months,
    Days,
}

impl PivotDateGroup {
    /// The name Excel gives the field a grouping adds beside the date field itself.
    pub fn caption(self) -> &'static str {
        match self {
            PivotDateGroup::Years => "Years",
            PivotDateGroup::Quarters => "Quarters",
            PivotDateGroup::Months => "Months",
            PivotDateGroup::Days => "Days",
            PivotDateGroup::None => "Group",
        }
    }
    /// From the finest (days) to the coarsest (years), then the ungrouped field.
    pub fn fineness(self) -> u8 {
        match self {
            PivotDateGroup::Days => 0,
            PivotDateGroup::Months => 1,
            PivotDateGroup::Quarters => 2,
            PivotDateGroup::Years => 3,
            PivotDateGroup::None => 4,
        }
    }
}

/// An item of a field on the other axis that a sort by value takes its values from (e.g. the
/// "Apples" column). The field is named by source column and date grouping, so two levels
/// grouped from one date column (Years and Quarters) stay apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotScopeItem {
    pub source_col: String,
    pub date_group: PivotDateGroup,
    /// The item's label.
    pub item: String,
}

impl PivotScopeItem {
    /// Whether this names an item of `f`.
    pub fn is_of(&self, f: &PivotField) -> bool {
        self.date_group == f.date_group && self.source_col.eq_ignore_ascii_case(&f.source_col)
    }
}

/// A field placed in the Rows or Columns area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotField {
    /// Source column header name.
    pub source_col: String,
    pub sort: PivotSort,
    pub date_group: PivotDateGroup,
    /// Item labels whose detail is hidden (collapsed).
    pub collapsed_items: Vec<String>,
    /// Custom name shown in the field's header (Field Settings > Custom Name); `None` = the
    /// source column name.
    pub caption: Option<String>,
    /// Sort the items by this value field (its caption) instead of by their labels, in the
    /// `sort` direction (Sort > More Sort Options > by value). Ignored when `sort` is `None`.
    pub sort_by: Option<String>,
    /// Where `sort_by` takes its values: an item of each field on the other axis, outer field
    /// first, up to the first field it doesn't name (e.g. sort the rows by the "Apples" column).
    /// Empty, or naming an item that isn't there, = the grand total.
    pub sort_scope: Vec<PivotScopeItem>,
    /// Manual item order (item labels), used when `sort` is `None`; unlisted items follow in
    /// source order (date groups in date order).
    pub item_order: Vec<String>,
    /// Renamed items: (item label, caption shown instead).
    pub item_captions: Vec<(String, String)>,
    /// Subtotals of this field; `None` = the table's `subtotals`.
    pub subtotal: Option<bool>,
    /// Repeat the item labels on every row (Outline/Tabular, Repeat Item Labels).
    pub repeat_labels: bool,
    /// Show the items without records too (Field Settings › Show items with no data).
    pub show_empty: bool,
    /// Number format of the item labels (Field Settings > Number Format); `None` = the source
    /// column's format.
    pub number_format: Option<String>,
}

impl PivotField {
    /// The header text: the custom name, else the source column name.
    pub fn header(&self) -> &str {
        self.caption.as_deref().unwrap_or(&self.source_col)
    }
}

/// Summarize-values-by function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotFunc {
    #[default]
    Sum,
    Count,
    Average,
    Max,
    Min,
    Product,
    CountNumbers,
    /// Number of different non-empty values (Excel's Distinct Count, a Data Model summary).
    /// A workbook file has no field for it: it is saved as Count.
    DistinctCount,
    StdDev,
    StdDevP,
    Var,
    VarP,
}

/// Show-values-as transform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PivotShowAs {
    #[default]
    Normal,
    PercentOfGrandTotal,
    PercentOfColumnTotal,
    PercentOfRowTotal,
    /// Running total in the first row field.
    RunningTotal,
    /// Rank largest to smallest among sibling row items.
    Rank,
}

/// A field in the Values area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotValue {
    pub source_col: String,
    pub func: PivotFunc,
    /// Caption, e.g. "Sum of Sales".
    pub name: String,
    pub show_as: PivotShowAs,
    pub number_format: Option<String>,
}

/// A report filter (or, for a field also in Rows/Columns, its hidden-items filter).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotFilter {
    pub source_col: String,
    /// Item labels shown; `None` = all.
    pub selected: Option<Vec<String>>,
    /// Custom name shown for a report filter's field; `None` = the source column name.
    pub caption: Option<String>,
    /// Renamed items of a report filter's field: (item label, caption shown instead).
    pub item_captions: Vec<(String, String)>,
    /// A filter the report doesn't show, as a slicer over a field that is in no area sets.
    pub off_report: bool,
}

/// A PivotTable: its definition, where its output was last written, and the source header names
/// its cache holds. The output itself is static cell values and styles on the sheet, rewritten on
/// every refresh.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotTable {
    pub id: u32,
    pub name: String,
    /// Source: range formula text (`Sheet1!$A$1:$E$200`), a table name or a defined name.
    pub source: String,
    /// Top-left of the output body on the pivot's sheet.
    pub anchor: CellRef,
    pub rows: Vec<PivotField>,
    pub columns: Vec<PivotField>,
    pub values: Vec<PivotValue>,
    pub filters: Vec<PivotFilter>,
    pub layout: PivotLayout,
    /// PivotTable Options › Data › Enable show details: Show Details lists a value cell's
    /// source records only while this is on.
    pub enable_show_details: bool,
    /// Grand total for each row (the "Grand Total" column), like Excel's "On for Rows".
    pub grand_totals_rows: bool,
    /// Grand total for each column (the "Grand Total" row), like Excel's "On for Columns".
    pub grand_totals_cols: bool,
    pub subtotals: bool,
    /// Subtotals at the top of each group (Compact/Outline); otherwise below it.
    pub subtotals_top: bool,
    pub style: String,
    pub show_headers: bool,
    /// Area written by the last refresh.
    pub last_range: Option<RangeRef>,
    /// Header of the row labels in Compact layout; `None` = "Row Labels".
    pub row_header_caption: Option<String>,
    /// Header of the column labels in Compact layout; `None` = "Column Labels".
    pub col_header_caption: Option<String>,
    /// Caption of the Values field; `None` = "Values".
    pub data_caption: Option<String>,
    /// Caption of the grand totals; `None` = "Grand Total".
    pub grand_total_caption: Option<String>,
    /// Shown in value cells that summarize no records (For empty cells show); `None` = blank.
    pub empty_caption: Option<String>,
    /// Shown in value cells that give an error (For error values show); `None` = the error itself.
    pub error_caption: Option<String>,
    /// Show the Values row: a header row with `data_caption` above the value captions
    /// (Outline/Tabular, several values and no column field). Excel's default is on.
    pub show_values_row: bool,
    /// Whether the report does have the Values row, as the file says; `None` = by the options.
    pub values_row: Option<bool>,
    /// What the report uses that isn't modelled, so a refresh would change it: it is left as it is.
    pub not_modelled: Option<String>,
    /// The fields that group the items of another, as its file has them. The areas name them as
    /// they name a source column. They can be refreshed, not edited (see [`Self::not_editable`]).
    #[serde(default)]
    pub groups: Vec<PivotGroups>,
    /// Where the parts of the report that the file brought are on its sheet, so a refresh gives the
    /// new cells the look of the old ones. `None` = the report has the look of its `style`.
    #[serde(default)]
    pub shape: Option<PivotShape>,
    /// Classic PivotTable layout (fields dragged in the grid): with one value field and no
    /// column field, the value caption sits above the row headers and the column reads "Total".
    pub classic_layout: bool,
    /// Calculated fields, usable in the Values area by name.
    pub calculated_fields: Vec<PivotCalcField>,
    /// Where GETPIVOTDATA finds the report's value cells, as of the last refresh. Shared between
    /// workbook clones (so editing the pivot's sheet doesn't copy it), set on refresh and saved
    /// with the report, so a reopened unrefreshed pivot still reads the report it stored. Only a
    /// pivot loaded without one (XLSX) builds it on first use, checked against the stored report.
    pub data_index: PivotLookup,
    /// The Σ Values pseudo-field (it exists with two or more value fields) sits in Rows rather
    /// than Columns (Excel's "values on rows").
    pub values_on_rows: bool,
    /// Position of Σ Values among the row fields (`None` = after the last). Only used with
    /// `values_on_rows`: in Columns Σ Values always comes after the last column field.
    pub values_position: Option<usize>,
    /// Source column header texts as of the last refresh or XLSX load, so saving before a
    /// refresh preserves the cache fields if source headers were renamed. A repeated header is
    /// listed as itself; the cache field names number it.
    pub cache_fields: Vec<String>,
}

/// Everything but `cache_fields` and `shape`, which a load fills in from the file, not from the definition. The
/// fields are listed without `..`, so a new one does not compile until it is compared here.
impl PartialEq for PivotTable {
    fn eq(&self, other: &Self) -> bool {
        let PivotTable {
            id,
            name,
            source,
            anchor,
            rows,
            columns,
            values,
            filters,
            layout,
            enable_show_details,
            grand_totals_rows,
            grand_totals_cols,
            subtotals,
            subtotals_top,
            style,
            show_headers,
            last_range,
            row_header_caption,
            col_header_caption,
            data_caption,
            grand_total_caption,
            empty_caption,
            error_caption,
            show_values_row,
            values_row,
            not_modelled,
            groups,
            shape: _,
            classic_layout,
            calculated_fields,
            data_index,
            values_on_rows,
            values_position,
            cache_fields: _,
        } = self;
        *id == other.id
            && *name == other.name
            && *source == other.source
            && *anchor == other.anchor
            && *rows == other.rows
            && *columns == other.columns
            && *values == other.values
            && *filters == other.filters
            && *layout == other.layout
            && *enable_show_details == other.enable_show_details
            && *grand_totals_rows == other.grand_totals_rows
            && *grand_totals_cols == other.grand_totals_cols
            && *subtotals == other.subtotals
            && *subtotals_top == other.subtotals_top
            && *style == other.style
            && *show_headers == other.show_headers
            && *last_range == other.last_range
            && *row_header_caption == other.row_header_caption
            && *col_header_caption == other.col_header_caption
            && *data_caption == other.data_caption
            && *grand_total_caption == other.grand_total_caption
            && *empty_caption == other.empty_caption
            && *error_caption == other.error_caption
            && *show_values_row == other.show_values_row
            && *values_row == other.values_row
            && *not_modelled == other.not_modelled
            && *groups == other.groups
            && *classic_layout == other.classic_layout
            && *calculated_fields == other.calculated_fields
            && *data_index == other.data_index
            && *values_on_rows == other.values_on_rows
            && *values_position == other.values_position
    }
}

impl PivotTable {
    /// Whether it has the definition of `read`; only its place and its source can be others.
    pub fn same_report(&self, read: &PivotTable) -> bool {
        *read == PivotTable { anchor: read.anchor, last_range: read.last_range, source: read.source.clone(), ..self.clone() }
    }

    /// What the report uses that keeps its definition from being changed, if anything does.
    pub fn not_editable(&self) -> Option<&str> {
        self.not_modelled.as_deref().or_else(|| (!self.groups.is_empty()).then_some("grouped items"))
    }
}

/// A field whose items are groups of those of another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PivotGroups {
    /// What the areas call it: no source column nor other field has this name.
    pub name: String,
    /// The source column, or the field listed before this one, that it groups.
    pub base: String,
    pub by: PivotGroupBy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PivotGroupBy {
    /// Items chosen by hand: (item, its group). One that isn't listed is in no group and shows as
    /// it is. `Value::Empty` is the blank item.
    Items(Vec<(Value, Value)>),
    /// Stretches of numbers.
    Numbers {
        /// Where the first starts; `None` = the lowest number of the source.
        start: Option<f64>,
        /// Where the last ends; `None` = the highest number of the source.
        end: Option<f64>,
        by: f64,
        /// The numbers are whole: a stretch ends one before the next.
        whole: bool,
        /// What follows the start in the name of the first group, which has the blank cells too.
        blank: String,
    },
}

impl PivotGroupBy {
    /// The groups of numbers from `start` to `end`, by name, from that of those before the start to
    /// that of those after the end, and what each of the others starts at. `None` when they are
    /// too many or not numbers.
    pub fn stretches(start: f64, end: f64, by: f64, whole: bool, blank: &str) -> Option<(Vec<String>, Vec<f64>)> {
        const MOST: f64 = 100_000.0;
        let text = gridcraft_core::number_to_text;
        let count = ((end - start) / by).floor();
        if !(by > 0.0 && count >= 0.0 && count < MOST) {
            return None;
        }
        // One that would start at the end isn't made: the last has the end too.
        let exact = count > 0.0 && start + count * by == end;
        let count = count as u32 + u32::from(!exact);
        let starts: Vec<f64> = (0..count).map(|i| start + f64::from(i) * by).collect();
        let last = if exact { end } else { start + f64::from(count) * by };
        let mut names = vec![format!("<{}{blank}", text(start))];
        for (i, from) in starts.iter().enumerate() {
            let to = from + by;
            let inner = whole && !(exact && i + 1 == starts.len());
            names.push(format!("{}-{}", text(*from), text(if inner { to - 1.0 } else { to })));
        }
        names.push(format!(">{}", text(last)));
        Some((names, starts))
    }
}

/// The parts of a report on its sheet.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotShape {
    /// Rows from the anchor to the first value.
    pub header_rows: u32,
    /// Columns from the anchor to the first value.
    pub label_cols: u32,
    /// The last row is the grand total.
    pub grand_row: bool,
    /// The last column is the grand total.
    pub grand_col: bool,
    /// The value fields that it shows: one that changes gets its number format on its cells.
    pub values: Vec<PivotValue>,
}

/// The words a report writes by itself, in the language of the program, as in Excel. A definition
/// (chosen items, their order, names) always has the English ones, so it means the same in any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PivotWords {
    /// A report filter with every item.
    pub all: String,
    pub multiple_items: String,
    /// The item of the blank cells.
    pub blank: String,
    pub row_labels: String,
    pub column_labels: String,
    pub values: String,
    pub grand_total: String,
    /// The only column of a report without column fields.
    pub total: String,
    /// The subtotal of an item; `{}` is its name.
    pub item_total: String,
    /// The grand total of one of several values; `{}` is the value's name.
    pub value_total: String,
    /// The fields that group dates: years, quarters, months and days.
    pub groups: [String; 4],
    pub quarters: [String; 4],
    pub months: [String; 12],
}

/// The quarters as a definition names them.
pub const PIVOT_QUARTERS: [&str; 4] = ["Qtr1", "Qtr2", "Qtr3", "Qtr4"];
/// The months as a definition names them.
pub const PIVOT_MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl Default for PivotWords {
    fn default() -> Self {
        let own = |s: &str| s.to_string();
        Self {
            all: own("(All)"),
            multiple_items: own("(Multiple Items)"),
            blank: own("(blank)"),
            row_labels: own("Row Labels"),
            column_labels: own("Column Labels"),
            values: own("Values"),
            grand_total: own("Grand Total"),
            total: own("Total"),
            item_total: own("{} Total"),
            value_total: own("Total {}"),
            groups: ["Years", "Quarters", "Months", "Days"].map(own),
            quarters: PIVOT_QUARTERS.map(own),
            months: PIVOT_MONTHS.map(own),
        }
    }
}

impl PivotWords {
    /// What to show for the item that a definition calls `label`, when it isn't the same.
    pub fn item(&self, label: &str, group: PivotDateGroup) -> Option<String> {
        let month = |m: &str| PIVOT_MONTHS.iter().position(|x| *x == m).and_then(|i| self.months.get(i)).cloned();
        let shown = match group {
            _ if label == "(blank)" => Some(self.blank.clone()),
            PivotDateGroup::Quarters => PIVOT_QUARTERS.iter().position(|q| *q == label).and_then(|i| self.quarters.get(i)).cloned(),
            PivotDateGroup::Months => month(label),
            PivotDateGroup::Days => label.split_once('-').and_then(|(day, m)| Some(format!("{day}-{}", month(m)?))),
            PivotDateGroup::None | PivotDateGroup::Years => None,
        };
        shown.filter(|s| s != label)
    }
}

/// A calculated field: a formula over other fields (`=Sales*0.1`, `='Unit Price'*Units`). As in
/// Excel, it is evaluated on the sums of the fields it names for each report cell, not per record.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PivotCalcField {
    pub name: String,
    /// Formula text, starting with `=`.
    pub formula: String,
}

/// One value cell of a computed PivotTable report: the value field, the row and column items
/// that locate it (fewer for subtotals, none for the grand total) and where the report shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotDataCell {
    /// The value field's caption ("Sum of Sales").
    pub data_field: String,
    /// The value field's source column ("Sales").
    pub source_col: String,
    pub items: Vec<PivotItemRef>,
    /// Row and column of the cell, counted from the report's top-left cell.
    pub row: u32,
    pub col: u32,
}

/// Builds a PivotTable's value cells from its source (`sheet` is the pivot's sheet). The engine
/// sets it; the model can't compute reports.
pub type PivotIndexer = fn(&crate::Workbook, usize, &PivotTable) -> Result<Vec<PivotDataCell>, String>;
pub static PIVOT_INDEXER: std::sync::OnceLock<PivotIndexer> = std::sync::OnceLock::new();

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// One part of a lookup key: length-prefixed, so no label text can imitate a separator.
fn key_part(out: &mut String, s: &str) {
    out.push_str(&s.len().to_string());
    out.push(':');
    out.push_str(s);
}

/// The lookup key of a value field with field/item labels (names ignore case and outer blanks).
/// Each item is `(field, label, is_bool)`: a Boolean item and a text item with the same label
/// are different items.
pub fn pivot_key(data_field: &str, items: &[(&str, &str, bool)]) -> String {
    let mut parts: Vec<String> = items
        .iter()
        .map(|(f, l, b)| {
            let mut p = String::new();
            key_part(&mut p, &norm(f));
            key_part(&mut p, &norm(l));
            p.push(if *b { 'b' } else { 't' });
            p
        })
        .collect();
    parts.sort_unstable();
    let mut key = String::new();
    key_part(&mut key, &norm(data_field));
    key.push_str(&parts.len().to_string());
    key.push('|');
    for p in parts {
        key.push_str(&p);
    }
    key
}

#[derive(Default)]
struct LookupInner {
    cells: std::sync::OnceLock<Vec<PivotDataCell>>,
    keys: std::sync::OnceLock<std::collections::HashMap<String, usize>>,
}

/// A PivotTable's GETPIVOTDATA index. Clones share it, so `Workbook` clones per command stay
/// cheap however large the report is. The cells are set on refresh or on first use; the hash of
/// them is built on the first lookup.
#[derive(Clone, Default)]
pub struct PivotLookup(std::sync::Arc<LookupInner>);

impl PivotLookup {
    /// The value cells, if they were set.
    pub fn cells(&self) -> Option<&[PivotDataCell]> {
        self.0.cells.get().map(Vec::as_slice)
    }

    /// Sets the value cells (the first set wins) and returns them.
    pub fn set_cells(&self, cells: Vec<PivotDataCell>) -> &[PivotDataCell] {
        self.0.cells.get_or_init(|| cells)
    }

    /// The cell with this value field and exactly these items, by hash.
    pub fn find(&self, data_field: &str, items: &[(&str, &str, bool)]) -> Option<&PivotDataCell> {
        let cells = self.0.cells.get()?;
        let keys = self.0.keys.get_or_init(|| {
            let mut m = std::collections::HashMap::with_capacity(cells.len());
            for (i, c) in cells.iter().enumerate() {
                let items: Vec<(&str, &str, bool)> =
                    c.items.iter().map(|it| (it.field.as_str(), it.label.as_str(), matches!(it.value, Value::Bool(_)))).collect();
                m.entry(pivot_key(&c.data_field, &items)).or_insert(i);
                m.entry(pivot_key(&c.source_col, &items)).or_insert(i);
            }
            m
        });
        keys.get(&pivot_key(data_field, items)).and_then(|i| cells.get(*i))
    }
}

impl std::fmt::Debug for PivotLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PivotLookup({} cells)", self.cells().map_or(0, <[PivotDataCell]>::len))
    }
}

/// Saved as the list of value cells (or nothing before the first refresh); the hash is rebuilt.
/// An empty list is never saved: it is no index, and restoring one would lock the shared lookup
/// against the lazy rebuild that a reopened workbook needs.
impl Serialize for PivotLookup {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.cells().filter(|cells| !cells.is_empty()).serialize(s)
    }
}

impl<'de> Deserialize<'de> for PivotLookup {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let l = PivotLookup::default();
        if let Some(cells) = Option::<Vec<PivotDataCell>>::deserialize(d)?
            && !cells.is_empty()
        {
            l.set_cells(cells);
        }
        Ok(l)
    }
}

/// The index is a cache, not part of a PivotTable's identity.
impl PartialEq for PivotLookup {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A row or column field item: the field's source column, the item's label and its value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PivotItemRef {
    pub field: String,
    pub label: String,
    pub value: Value,
}

impl Default for PivotTable {
    fn default() -> Self {
        PivotTable {
            id: 0,
            name: "PivotTable1".into(),
            source: String::new(),
            anchor: CellRef::default(),
            rows: vec![],
            columns: vec![],
            values: vec![],
            filters: vec![],
            layout: PivotLayout::Compact,
            enable_show_details: true,
            grand_totals_rows: true,
            grand_totals_cols: true,
            subtotals: true,
            subtotals_top: true,
            style: "PivotStyleLight16".into(),
            show_headers: true,
            last_range: None,
            row_header_caption: None,
            col_header_caption: None,
            data_caption: None,
            grand_total_caption: None,
            empty_caption: None,
            error_caption: None,
            show_values_row: true,
            values_row: None,
            not_modelled: None,
            groups: vec![],
            shape: None,
            classic_layout: false,
            calculated_fields: vec![],
            data_index: PivotLookup::default(),
            values_on_rows: false,
            values_position: None,
            cache_fields: vec![],
        }
    }
}

#[cfg(test)]
mod pivot_lookup_tests {
    use super::*;

    fn cell(field: &str, label: &str, value: Value, row: u32) -> PivotDataCell {
        PivotDataCell {
            data_field: "Sum of Sales".into(),
            source_col: "Sales".into(),
            items: vec![PivotItemRef { field: field.into(), label: label.into(), value }],
            row,
            col: 1,
        }
    }

    #[test]
    fn labels_with_separator_characters_do_not_collide() {
        let l = PivotLookup::default();
        // Two different (field, label) pairs that a separator-joined key would make identical.
        l.set_cells(vec![cell("A\u{2}B", "C", Value::Text("C".into()), 1), cell("A", "B\u{2}C", Value::Text("B\u{2}C".into()), 2)]);
        assert_eq!(l.find("Sales", &[("A\u{2}B", "C", false)]).unwrap().row, 1);
        assert_eq!(l.find("Sales", &[("A", "B\u{2}C", false)]).unwrap().row, 2);
        // A label carrying the old pair separator cannot stand for two items.
        assert!(l.find("Sales", &[("A", "B", false), ("C", "D", false)]).is_none());
    }

    #[test]
    fn boolean_and_text_items_with_one_label_are_different_items() {
        let l = PivotLookup::default();
        l.set_cells(vec![cell("Flag", "TRUE", Value::Text("TRUE".into()), 1), cell("Flag", "TRUE", Value::Bool(true), 2)]);
        assert_eq!(l.find("Sales", &[("Flag", "TRUE", true)]).unwrap().row, 2);
        assert_eq!(l.find("Sales", &[("Flag", "TRUE", false)]).unwrap().row, 1);
    }

    #[test]
    fn index_round_trips_through_serde() {
        let l = PivotLookup::default();
        l.set_cells(vec![cell("Region", "East", Value::Text("East".into()), 1)]);
        let back: PivotLookup = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(back.find("Sales", &[("Region", "East", false)]).unwrap().row, 1);
        let none: PivotLookup = serde_json::from_str(&serde_json::to_string(&PivotLookup::default()).unwrap()).unwrap();
        assert!(none.cells().is_none());
    }

    #[test]
    fn an_empty_lookup_is_saved_as_no_index() {
        // An empty cell list is no index, so it must not be saved as an empty one: restoring an
        // empty index counts as an initialized lookup, which blocks the lazy rebuild.
        let l = PivotLookup::default();
        l.set_cells(vec![]);
        let saved = serde_json::to_string(&l).unwrap();
        assert_eq!(saved, "null", "an empty lookup saves no index: {saved}");
        let back: PivotLookup = serde_json::from_str("[]").unwrap();
        assert!(back.cells().is_none(), "an empty saved list restores no index");
    }

    #[test]
    fn equality_covers_the_captions_and_layout_but_not_the_cached_names() {
        let base = PivotTable::default();
        let caption = || Some("X".to_string());
        let changed = [
            PivotTable { row_header_caption: caption(), ..base.clone() },
            PivotTable { col_header_caption: caption(), ..base.clone() },
            PivotTable { data_caption: caption(), ..base.clone() },
            PivotTable { grand_total_caption: caption(), ..base.clone() },
            PivotTable { empty_caption: caption(), ..base.clone() },
            PivotTable { error_caption: caption(), ..base.clone() },
            PivotTable { show_values_row: false, ..base.clone() },
            PivotTable { classic_layout: true, ..base.clone() },
        ];
        for pt in changed {
            assert_ne!(pt, base);
        }
        assert_eq!(PivotTable { cache_fields: vec!["Region".into()], ..base.clone() }, base);
    }
}
