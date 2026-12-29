//! Columns and rows: their sizes, outline and default styles, from the runs the file states.

use gridcraft_core::{MAX_COLS, MAX_ROWS};
use gridcraft_model::{LineInfo, Sheet, StyleId};

use super::style::Line;

/// Rows or columns of one sheet given a size or style of their own; a longer run is left out.
const MAX_LINES: u32 = 200_000;
/// LibreOffice's column width and row height, in points.
const COL_WIDTH: f64 = 64.0;
const ROW_HEIGHT: f64 = 12.8;
/// A run this long gives the sheet its default size.
const DEFAULT_RUN: [u32; 2] = [1000, 256];
const MAX_OUTLINE: u8 = 7;
/// Page breaks an `.xlsx` sheet can have in each direction.
const MAX_BREAKS: usize = 1023;

/// `table:table-column` or `table:table-row`, and how many it stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Run {
    pub first: u32,
    pub count: u32,
    pub line: Line,
    pub hidden: bool,
    pub outline: u8,
    /// The group that ends just before it is closed.
    pub collapsed: bool,
    pub style: Option<StyleId>,
}

pub(super) struct Lines {
    row: bool,
    max: u32,
    runs: Vec<Run>,
    level: u8,
    /// A closed group has just ended: the next row or column holds its button.
    closed: bool,
    /// Where each open group starts in `runs`.
    open: Vec<usize>,
    /// Where a page starts by the author's choice.
    pub breaks: Vec<u32>,
    /// The first and last row or column repeated on every page.
    pub header: Option<(u32, u32)>,
}

impl Lines {
    pub fn rows() -> Lines {
        Lines { row: true, max: MAX_ROWS, runs: vec![], level: 0, closed: false, open: vec![], breaks: vec![], header: None }
    }

    pub fn cols() -> Lines {
        Lines { row: false, max: MAX_COLS, ..Lines::rows() }
    }

    /// The first row or column after those read.
    pub fn end(&self) -> u32 {
        self.runs.last().map_or(0, |r| r.first + r.count)
    }

    /// An outline group starts.
    pub fn open(&mut self) {
        self.level = self.level.saturating_add(1);
        self.open.push(self.runs.len());
    }

    /// The innermost group ends. The lines of one that is closed are hidden.
    pub fn close(&mut self, shown: bool) {
        self.level = self.level.saturating_sub(1);
        let from = self.open.pop().unwrap_or(self.runs.len());
        if !shown {
            for r in self.runs.iter_mut().skip(from) {
                r.hidden = true;
            }
            self.closed = true;
        }
    }

    pub fn push(&mut self, mut run: Run, header: bool) {
        run.first = self.end();
        run.count = run.count.min(self.max - run.first);
        if run.count == 0 {
            return;
        }
        if run.line.page_break {
            let room = MAX_BREAKS.saturating_sub(self.breaks.len());
            self.breaks.extend((run.first..run.first + run.count).filter(|n| *n > 0).take(room));
        }
        run.outline = self.level.min(MAX_OUTLINE);
        run.collapsed = std::mem::take(&mut self.closed);
        if header {
            let last = run.first + run.count - 1;
            self.header = Some((self.header.map_or(run.first, |h| h.0), last));
        }
        // A group that has just started has its own runs, which closing it hides.
        let starts = self.open.last() == Some(&self.runs.len());
        // LibreOffice writes the last row of the sheet apart from the equal ones before it.
        match self.runs.last_mut() {
            Some(last) if Run { first: last.first, count: last.count, collapsed: last.collapsed, ..run } == *last && !run.collapsed && !starts => {
                last.count += run.count;
            }
            _ => self.runs.push(run),
        }
    }

    /// The default cell style of column `c`.
    pub fn style_at(&self, c: u32) -> StyleId {
        let i = self.runs.partition_point(|r| r.first <= c);
        i.checked_sub(1).and_then(|i| self.runs.get(i)).filter(|r| c < r.first + r.count).and_then(|r| r.style).unwrap_or_default()
    }

    /// Stores the lines in `sheet`. True when some were left out.
    pub fn apply(&self, sheet: &mut Sheet) -> bool {
        let longest = self.runs.iter().filter(|r| r.count >= DEFAULT_RUN[usize::from(!self.row)]).max_by_key(|r| r.count).map(|r| r.first);
        let default = self.runs.iter().find(|r| Some(r.first) == longest).filter(|r| !r.hidden).and_then(|r| r.line.size);
        let default = self.px(default.unwrap_or(if self.row { ROW_HEIGHT } else { COL_WIDTH }));
        if self.row {
            sheet.default_row_height = default;
        } else {
            sheet.default_col_width = default;
        }
        // Every row from some point on hidden is what the sheet hides, not that of so many rows.
        let rest = self.runs.last().filter(|r| self.row && r.hidden && r.count >= DEFAULT_RUN[0] && r.outline == 0);
        let mut left = false;
        let mut room = MAX_LINES;
        for r in self.runs.iter().filter(|r| rest.is_none_or(|rest| rest.first != r.first)) {
            let px = r.line.size.map(|s| self.px(s));
            // A size the file calls fixed is kept as one, unless it is the whole sheet's.
            let custom = px.is_some() && !r.line.optimal && !(Some(r.first) == longest && px == Some(default));
            let info = LineInfo {
                size: px.filter(|px| custom || (px - default).abs() > 0.5),
                xlsx_width: None,
                hidden: r.hidden,
                outline: r.outline,
                collapsed: false,
                // A row's style hides its columns', the Normal style too.
                style: r.style.filter(|s| self.row || *s != StyleId::DEFAULT),
                custom,
            };
            if r.collapsed {
                sheet_lines(sheet, self.row).entry(r.first).or_default().collapsed = true;
            }
            if info == LineInfo::default() {
                continue;
            }
            if r.count > room {
                left = true;
                continue;
            }
            room -= r.count;
            for i in r.first..r.first + r.count {
                let info = LineInfo { collapsed: r.collapsed && i == r.first, ..info };
                sheet_lines(sheet, self.row).insert(i, info);
            }
        }
        if let Some(rest) = rest {
            // Only a row that is there can be shown.
            for r in 0..rest.first {
                sheet.rows.entry(r).or_default();
            }
            sheet.hide_other_rows();
        }
        left
    }

    /// Points as pixels: a column has a whole number of them, a row a height to a quarter point.
    fn px(&self, pt: f64) -> f32 {
        if self.row {
            // The file rounds to a thousandth of a centimetre.
            crate::tables::pt_to_px((pt * 20.0).round() / 20.0)
        } else {
            (pt * 4.0 / 3.0).round().min(1790.0) as f32
        }
    }
}

fn sheet_lines(sheet: &mut Sheet, row: bool) -> &mut std::collections::BTreeMap<u32, LineInfo> {
    if row { &mut sheet.rows } else { &mut sheet.cols }
}
