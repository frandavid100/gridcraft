//! The data of other workbooks that a file keeps for the formulas that refer to them.

use std::sync::{Arc, OnceLock};

use gridcraft_core::RangeRef;

use crate::Sheet;

/// Where the numbers of the sheets of other workbooks start, past any sheet of this one. An area
/// a formula reads can be on one of them ([`crate::Workbook::sheet`] gives it), never one a
/// command writes to.
pub const EXTERNAL_SHEETS: usize = 1 << 30;
const SHEETS: usize = 1 << 16;

/// What a file keeps of one workbook.
#[derive(Clone, Debug, Default)]
pub struct ExternalData {
    /// The names of all its sheets, in order, and the cells kept of each: `None` when the file has
    /// none, or says that they could not be read. A cell that isn't kept is blank.
    pub sheets: Vec<(String, Option<Arc<Sheet>>)>,
    /// Its names that are a range: the name, the sheet it is of when it is of one, and the range.
    pub names: Vec<(String, Option<usize>, usize, RangeRef)>,
}

/// One workbook that formulas refer to, read when a formula first needs it.
#[derive(Debug)]
pub struct ExternalBook {
    part: Arc<[u8]>,
    read: fn(&[u8]) -> ExternalData,
    data: OnceLock<ExternalData>,
}

impl ExternalBook {
    pub fn new(part: Arc<[u8]>, read: fn(&[u8]) -> ExternalData) -> Self {
        ExternalBook { part, read, data: OnceLock::new() }
    }

    fn data(&self) -> &ExternalData {
        self.data.get_or_init(|| (self.read)(&self.part))
    }
}

/// The workbooks formulas refer to as `[1]`, `[2]`… in that order.
#[derive(Clone, Debug, Default)]
pub struct ExternalBooks(pub Arc<Vec<ExternalBook>>);

/// They are what the kept parts of the workbook say, which are compared.
impl PartialEq for ExternalBooks {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl ExternalBooks {
    /// The book of a qualifier (`[2]Sheet1`, `[2]`) with its place, and what follows it.
    fn book<'q>(&self, qualifier: &'q str) -> Option<(usize, &ExternalData, &'q str)> {
        let (number, rest) = qualifier.strip_prefix('[')?.split_once(']')?;
        let at = number.parse::<usize>().ok()?.checked_sub(1)?;
        Some((at, self.0.get(at)?.data(), rest))
    }

    fn place(book: usize, sheet: usize) -> Option<usize> {
        (sheet < SHEETS).then(|| EXTERNAL_SHEETS + book * SHEETS + sheet)
    }

    /// The number of the sheet that `[2]Sheet1` names, if its cells are kept.
    pub fn sheet_index(&self, qualifier: &str) -> Option<usize> {
        if self.0.is_empty() {
            return None;
        }
        let (book, data, name) = self.book(qualifier)?;
        let sheet = data.sheets.iter().position(|(n, cells)| cells.is_some() && gridcraft_core::same_name(n, name))?;
        Self::place(book, sheet)
    }

    /// The numbers of the sheets that `[2]Jan:Dec` names, if the cells of them all are kept.
    pub fn span(&self, first: &str, last: &str) -> Option<Vec<usize>> {
        if self.0.is_empty() {
            return None;
        }
        let (book, data, first) = self.book(first)?;
        let find = |name: &str| data.sheets.iter().position(|(n, _)| gridcraft_core::same_name(n, name));
        let (i, j) = (find(first)?, find(last)?);
        (i.min(j)..=i.max(j)).map(|s| data.sheets.get(s)?.1.as_ref().and_then(|_| Self::place(book, s))).collect()
    }

    /// The range that `name` is in the workbook, or the sheet of it, that `qualifier` names.
    pub fn name(&self, qualifier: &str, name: &str) -> Option<(usize, RangeRef)> {
        if self.0.is_empty() {
            return None;
        }
        let (book, data, sheet) = self.book(qualifier)?;
        let scope = if sheet.is_empty() { None } else { Some(data.sheets.iter().position(|(n, _)| gridcraft_core::same_name(n, sheet))?) };
        let found = |scope: Option<usize>| data.names.iter().find(|(n, of, ..)| *of == scope && gridcraft_formula::same_name(n, name));
        let (.., on, range) = found(scope).or_else(|| found(None))?;
        data.sheets.get(*on)?.1.as_ref()?;
        Some((Self::place(book, *on)?, *range))
    }

    /// The kept cells of sheet number `i`, from [`EXTERNAL_SHEETS`] on.
    pub fn sheet(&self, i: usize) -> Option<&Sheet> {
        let i = i.checked_sub(EXTERNAL_SHEETS)?;
        self.0.get(i / SHEETS)?.data().sheets.get(i % SHEETS)?.1.as_deref()
    }
}
