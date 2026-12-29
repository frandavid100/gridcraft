//! Which rows and columns of the compared sheet are which of the open one's, so that an inserted
//! row is one difference and not everything below it.
//!
//! Columns match first, by the cells they have in common wherever those are, which rows inserted
//! at the same time don't disturb. Rows then match in order, over the columns that did.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_formula::adjust::Axis;
use gridcraft_model::Sheet;

use super::{Content, filled};

/// Pairs of lines (weighed by their cells) looked at for one sheet before giving up on finding
/// which ones resemble each other.
const MAX_WORK: usize = 40_000_000;
/// The same for a sheet's columns, which a share of the cells is taken for.
const MAX_COLUMN_WORK: usize = 8_000_000;
/// Most pairs of lines matched by resemblance at once.
const MAX_PAIRS: usize = 4_000_000;

/// Lines only one side has, at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The first line in the compared file, or the one the open workbook's lines go before.
    pub file: u32,
    /// Lines only the file has. Zero when `new` isn't.
    pub gone: u32,
    /// Lines only the open workbook has.
    pub new: u32,
}

/// The lines two versions of a sheet don't share, in order. The rest match one to one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Lines {
    pub rows: Vec<Hunk>,
    pub cols: Vec<Hunk>,
}

/// `hunks` with the place of each one in the open workbook.
pub(crate) fn placed(hunks: &[Hunk]) -> impl DoubleEndedIterator<Item = (u32, Hunk)> {
    let mut shift = 0i64;
    let places: Vec<(u32, Hunk)> = hunks
        .iter()
        .map(|h| {
            let at = u32::try_from(i64::from(h.file) + shift).unwrap_or(0);
            shift += i64::from(h.new) - i64::from(h.gone);
            (at, *h)
        })
        .collect();
    places.into_iter()
}

fn to_file(hunks: &[Hunk], v: u32) -> u32 {
    let mut shift = 0i64;
    for (at, h) in placed(hunks) {
        if v < at {
            break;
        }
        // A line the file doesn't have stands for the one it goes before.
        if v < at.saturating_add(h.new) {
            return h.file;
        }
        shift += i64::from(h.gone) - i64::from(h.new);
    }
    u32::try_from(i64::from(v) + shift).unwrap_or(0)
}

fn to_book(hunks: &[Hunk], v: u32) -> u32 {
    let mut shift = 0i64;
    for (at, h) in placed(hunks) {
        if v < h.file {
            break;
        }
        if v < h.file.saturating_add(h.gone) {
            return at;
        }
        shift += i64::from(h.new) - i64::from(h.gone);
    }
    u32::try_from(i64::from(v) + shift).unwrap_or(0)
}

impl Lines {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.cols.is_empty()
    }

    pub fn of(&self, axis: Axis) -> &[Hunk] {
        if axis == Axis::Rows { &self.rows } else { &self.cols }
    }

    /// Where the open workbook's cells `r` are in the file.
    pub fn range_to_file(&self, r: RangeRef) -> RangeRef {
        self.map(r, to_file)
    }

    /// Where the file's cells `r` are in the open workbook.
    pub fn range_to_book(&self, r: RangeRef) -> RangeRef {
        self.map(r, to_book)
    }

    fn map(&self, r: RangeRef, f: fn(&[Hunk], u32) -> u32) -> RangeRef {
        let cell = |c: CellRef| CellRef::new(f(&self.rows, c.row), f(&self.cols, c.col));
        RangeRef::new(cell(r.start), cell(r.end))
    }

    /// The rows and columns only the open workbook has, there.
    pub fn only_in_book(&self) -> Vec<RangeRef> {
        let of = |axis: Axis| placed(self.of(axis)).filter(|(_, h)| h.new > 0).map(move |(at, h)| span(axis, at, h.new));
        of(Axis::Rows).chain(of(Axis::Cols)).collect()
    }
}

/// `count` whole lines from `at`.
pub(crate) fn span(axis: Axis, at: u32, count: u32) -> RangeRef {
    let last = at.saturating_add(count.saturating_sub(1));
    if axis == Axis::Rows { RangeRef::rows(at, last) } else { RangeRef::cols(at, last) }
}

/// A cell to look for: its column (or row), and what it holds.
type Item = (u32, u64);

/// The lines of `now` and `before` that match, and whether the sheets were small enough to look
/// at all of them.
pub(crate) fn align(now: &Sheet, before: &Sheet) -> (Lines, bool) {
    let (a, b) = (cells_of(before), cells_of(now));
    if a == b || a.is_empty() || b.is_empty() {
        return (Lines::default(), true);
    }
    let mut work = MAX_WORK;
    // Every column is held against every other. In a big sheet a share of their cells tells them
    // apart: those with certain values, the same on both sides, and the headings.
    let width = |cells: &[(CellRef, u64)]| cells.iter().map(|c| c.0.col as usize + 1).max().unwrap_or(0);
    let every = (a.len().saturating_mul(width(&b)).saturating_add(b.len().saturating_mul(width(&a))) / MAX_COLUMN_WORK + 1) as u64;
    let by_col = |cells: &[(CellRef, u64)]| {
        let some = cells.iter().filter(|(c, h)| c.row < 20 || h % every == 0);
        let mut out = lines_of(some.map(|(c, h)| (c.col, (0, *h))));
        out.iter_mut().for_each(|l| l.sort_unstable());
        out
    };
    let (cols, cols_whole) = matches(&by_col(&a), &by_col(&b), &mut work);
    let hunks = hunks_of(&cols);
    // The cells of matched columns, under the open workbook's column.
    let pairs: HashMap<u32, u32> = cols.iter().copied().collect();
    let last = cols.last().map_or(0, |p| p.0);
    let end = |x: u32| to_book(&hunks, x);
    let column = |c: u32| if c > last { Some(end(c)) } else { pairs.get(&c).copied() };
    let new: Vec<RangeRef> = placed(&hunks).filter(|(_, h)| h.new > 0).map(|(at, h)| span(Axis::Cols, at, h.new)).collect();
    let rows_a = lines_of(a.iter().filter_map(|(c, h)| Some((c.row, (column(c.col)?, *h)))));
    let rows_b = lines_of(b.iter().filter(|(c, _)| !new.iter().any(|r| r.contains(*c))).map(|(c, h)| (c.row, (c.col, *h))));
    let (rows, rows_whole) = matches(&rows_a, &rows_b, &mut work);
    let lines = Lines { rows: hunks_of(&rows), cols: hunks };
    // Two unrelated sheets, or one written anew, say less through their lines than by position.
    let found = if lines.is_empty() || cost(&a, &b, &lines) >= cost(&a, &b, &Lines::default()) { Lines::default() } else { lines };
    (found, cols_whole && rows_whole)
}

/// How many differences there are when the lines match as `lines` says.
fn cost(a: &[(CellRef, u64)], b: &[(CellRef, u64)], lines: &Lines) -> usize {
    let new = lines.only_in_book();
    let gone = |hunks: &[Hunk], v: u32| hunks.iter().any(|h| (h.file..h.file.saturating_add(h.gone)).contains(&v));
    let mut here: HashMap<CellRef, u64> = b.iter().filter(|(c, _)| !new.iter().any(|r| r.contains(*c))).copied().collect();
    let mut out = lines.rows.iter().chain(&lines.cols).map(|h| (h.new + h.gone) as usize).sum::<usize>();
    for (c, h) in a.iter().filter(|(c, _)| !gone(&lines.rows, c.row) && !gone(&lines.cols, c.col)) {
        let at = CellRef::new(to_book(&lines.rows, c.row), to_book(&lines.cols, c.col));
        out += usize::from(here.remove(&at) != Some(*h));
    }
    out + here.len()
}

/// What each cell was given, as a number that stays the same when the cell moves.
fn cells_of(sheet: &Sheet) -> Vec<(CellRef, u64)> {
    let arrays = filled(sheet);
    let of_array = |c: CellRef| arrays.iter().any(|(anchor, r)| *anchor != c && r.contains(c));
    let hash = |(c, cell)| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        match Content::of(cell)? {
            Content::Constant(_) if of_array(c) => return None,
            Content::Constant(Value::Number(n)) => (0, n.to_bits()).hash(&mut h),
            Content::Constant(v) => (1, format!("{v:?}")).hash(&mut h),
            Content::Formula(f) => (2, without_places(&f.text)).hash(&mut h),
            Content::Python(p) => (3, &p.code).hash(&mut h),
        }
        Some((c, h.finish()))
    };
    sheet.cells.iter().filter_map(hash).collect()
}

/// A formula without its cell references, which change when lines come or go.
fn without_places(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let end = |word: &mut String, out: &mut String| {
        let bare = word.replace('$', "");
        let digits = bare.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let place = digits.len() < bare.len() && bare.len() - digits.len() <= 3 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        if !place {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.trim_start_matches('=').chars().filter(|c| !c.is_whitespace()) {
        if c.is_alphanumeric() || matches!(c, '$' | '_' | '.') {
            word.extend(c.to_uppercase());
        } else {
            end(&mut word, &mut out);
            out.push(c);
        }
    }
    end(&mut word, &mut out);
    out
}

/// Each line's cells, up to the last line with any.
fn lines_of(cells: impl Iterator<Item = (u32, Item)>) -> Vec<Vec<Item>> {
    let mut out: Vec<Vec<Item>> = vec![];
    for (line, item) in cells {
        let line = line as usize;
        if out.len() <= line {
            out.resize_with(line + 1, Vec::new);
        }
        if let Some(l) = out.get_mut(line) {
            l.push(item);
        }
    }
    out
}

/// How many cells two sorted lines have in common.
fn common(a: &[Item], b: &[Item]) -> usize {
    let (mut a, mut b) = (a.iter().peekable(), b.iter().peekable());
    let mut n = 0;
    while let (Some(x), Some(y)) = (a.peek(), b.peek()) {
        match x.cmp(y) {
            std::cmp::Ordering::Less => a.next(),
            std::cmp::Ordering::Greater => b.next(),
            std::cmp::Ordering::Equal => {
                n += 1;
                b.next();
                a.next()
            }
        };
    }
    n
}

/// The lines of `a` and `b` that go together, in order; `false` when there were too many to look
/// at. After the last one the rest go by position.
fn matches(a: &[Vec<Item>], b: &[Vec<Item>], work: &mut usize) -> (Vec<(u32, u32)>, bool) {
    let mut m = Matcher { a, b, pairs: vec![], whole: true, work };
    m.between(0..a.len(), 0..b.len());
    let whole = m.whole;
    let mut out: Vec<(u32, u32)> = m.pairs.into_iter().filter_map(|(x, y)| Some((u32::try_from(x).ok()?, u32::try_from(y).ok()?))).collect();
    out.sort_unstable();
    (out, whole)
}

struct Matcher<'a> {
    a: &'a [Vec<Item>],
    b: &'a [Vec<Item>],
    pairs: Vec<(usize, usize)>,
    whole: bool,
    work: &'a mut usize,
}

impl Matcher<'_> {
    fn between(&mut self, mut a: Range<usize>, mut b: Range<usize>) {
        while !a.is_empty() && !b.is_empty() && self.a.get(a.start) == self.b.get(b.start) {
            self.pairs.push((a.start, b.start));
            (a.start, b.start) = (a.start + 1, b.start + 1);
        }
        while !a.is_empty() && !b.is_empty() && self.a.get(a.end - 1) == self.b.get(b.end - 1) {
            (a.end, b.end) = (a.end - 1, b.end - 1);
            self.pairs.push((a.end, b.end));
        }
        if a.is_empty() || b.is_empty() {
            return;
        }
        if a.len().saturating_mul(b.len()) <= MAX_PAIRS {
            return self.resembling(a, b);
        }
        let anchors = self.unique(a.clone(), b.clone());
        if anchors.is_empty() {
            self.whole = false;
            return;
        }
        let (mut x, mut y) = (a.start, b.start);
        for (i, j) in anchors {
            self.between(x..i, y..j);
            self.pairs.push((i, j));
            (x, y) = (i + 1, j + 1);
        }
        self.between(x..a.end, y..b.end);
    }

    /// The lines each side has once, in the longest run both have in the same order.
    fn unique(&self, a: Range<usize>, b: Range<usize>) -> Vec<(usize, usize)> {
        let once = |lines: &'_ [Vec<Item>], r: Range<usize>| {
            let mut out: HashMap<Vec<Item>, Option<usize>> = HashMap::new();
            for (i, l) in lines.iter().enumerate().take(r.end).skip(r.start).filter(|(_, l)| !l.is_empty()) {
                out.entry(l.clone()).and_modify(|x| *x = None).or_insert(Some(i));
            }
            out
        };
        let there = once(self.b, b);
        let mut both: Vec<(usize, usize)> = once(self.a, a).into_iter().filter_map(|(l, i)| Some((i?, (*there.get(&l)?)?))).collect();
        both.sort_unstable();
        // Longest increasing run: the last pair of the best one of each length, and what precedes.
        let mut ends: Vec<usize> = vec![];
        let mut previous: Vec<Option<usize>> = vec![None; both.len()];
        for (k, (_, j)) in both.iter().enumerate() {
            let n = ends.partition_point(|e| both.get(*e).is_some_and(|p| p.1 < *j));
            if let (Some(p), Some(e)) = (previous.get_mut(k), n.checked_sub(1).and_then(|n| ends.get(n))) {
                *p = Some(*e);
            }
            match ends.get_mut(n) {
                Some(e) => *e = k,
                None => ends.push(k),
            }
        }
        let mut out = vec![];
        let mut at = ends.last().copied();
        while let Some(k) = at {
            out.extend(both.get(k));
            at = previous.get(k).copied().flatten();
        }
        out.reverse();
        out
    }

    /// Matches the lines with most in common, at least half of the longer one, and then those left
    /// between two matches by position: a line with everything rewritten is still that line.
    fn resembling(&mut self, a: Range<usize>, b: Range<usize>) {
        let size = |lines: &[Vec<Item>], r: &Range<usize>| lines.get(r.clone()).map_or(0, |l| l.iter().map(|l| l.len() + 1).sum::<usize>());
        let cost = size(self.a, &a).saturating_mul(b.len()).saturating_add(size(self.b, &b).saturating_mul(a.len()));
        let Some(left) = self.work.checked_sub(cost) else {
            self.whole = false;
            return;
        };
        *self.work = left;
        // `best[i][j]`: the most in common from lines `i` and `j` on.
        let width = b.len() + 1;
        let mut best = vec![0u32; (a.len() + 1) * width];
        let mut alike = vec![false; a.len() * b.len()];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                let (Some(x), Some(y)) = (self.a.get(a.start + i), self.b.get(b.start + j)) else { continue };
                let n = common(x, y);
                let get = |i: usize, j: usize| best.get(i * width + j).copied().unwrap_or(0);
                let apart = get(i + 1, j).max(get(i, j + 1));
                // One point more for matching at all, so that blank lines do.
                let together = if 2 * n >= x.len().max(y.len()) { get(i + 1, j + 1) + u32::try_from(n * 8 + 1).unwrap_or(u32::MAX / 2) } else { 0 };
                if let Some(k) = alike.get_mut(i * b.len() + j) {
                    *k = together >= apart && together > 0;
                }
                if let Some(v) = best.get_mut(i * width + j) {
                    *v = apart.max(together);
                }
            }
        }
        let get = |i: usize, j: usize| best.get(i * width + j).copied().unwrap_or(0);
        let (mut i, mut j) = (0, 0);
        let (mut x, mut y) = (0, 0);
        while i < a.len() && j < b.len() {
            if alike.get(i * b.len() + j) == Some(&true) {
                self.pairs.extend((x..i).zip(y..j).map(|(p, q)| (a.start + p, b.start + q)));
                self.pairs.push((a.start + i, b.start + j));
                (i, j) = (i + 1, j + 1);
                (x, y) = (i, j);
            } else if get(i + 1, j) >= get(i, j + 1) {
                i += 1;
            } else {
                j += 1;
            }
        }
        // Lines after the last match are at the end, or before one matched already.
        self.pairs.extend((x..a.len()).zip(y..b.len()).map(|(p, q)| (a.start + p, b.start + q)));
    }
}

/// What lies between the matched lines.
fn hunks_of(pairs: &[(u32, u32)]) -> Vec<Hunk> {
    let (mut x, mut y) = (0, 0);
    let mut out = vec![];
    for (i, j) in pairs {
        let (gone, new) = (i - x, j - y);
        // The same number of lines on both sides, none like another, are lines rewritten.
        let same = gone.min(new);
        if gone != new {
            out.push(Hunk { file: x + same, gone: gone - same, new: new - same });
        }
        (x, y) = (i + 1, j + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<Vec<Item>> {
        text.split('|').map(|l| l.bytes().enumerate().map(|(i, b)| (i as u32, u64::from(b))).collect()).collect()
    }

    fn hunks(a: &str, b: &str) -> Vec<(u32, u32, u32)> {
        let (pairs, whole) = matches(&lines(a), &lines(b), &mut MAX_WORK.clone());
        assert!(whole);
        hunks_of(&pairs).into_iter().map(|h| (h.file, h.gone, h.new)).collect()
    }

    #[test]
    fn lines_match_by_what_they_have_in_common() {
        assert_eq!(hunks("abc|def|ghi", "abc|def|ghi"), []);
        assert_eq!(hunks("abc|def|ghi", "abc|xyz|def|ghi"), [(1, 0, 1)]);
        assert_eq!(hunks("abc|def|ghi|jkl", "abc|jkl"), [(1, 2, 0)]);
        assert_eq!(hunks("abc|def|ghi", "abc|deX|new|ghi"), [(2, 0, 1)], "a line with a change is the same line");
        assert_eq!(hunks("abc|def|ghi", "abc|xyz|ghi"), [], "one rewritten");
        assert_eq!(hunks("abc|def", "abc|def|new"), [], "after the last, by position");
        assert_eq!(hunks("abc||def||ghi", "new|abc||def|ghi"), [(0, 0, 1), (3, 1, 0)]);
    }

    #[test]
    fn places_go_from_one_side_to_the_other() {
        let l = Lines { rows: vec![Hunk { file: 2, gone: 0, new: 3 }, Hunk { file: 5, gone: 2, new: 0 }], cols: vec![] };
        let r = |t: &str| RangeRef::parse(t).unwrap();
        assert_eq!((l.range_to_file(r("A2:B7")), l.range_to_book(r("A3:B4"))), (r("A2:B4"), r("A6:B7")));
        assert_eq!((l.range_to_file(r("A9")), l.range_to_book(r("A8"))), (r("A8"), r("A9")));
        assert_eq!(l.only_in_book(), [r("3:5")]);
    }

    #[test]
    fn formulas_are_recognised_wherever_they_point() {
        assert_eq!(without_places("SUM(B2:$C$14)*1.21"), without_places("=sum( B3:C15 ) * 1.21"));
        assert_ne!(without_places("LOG10(A1)*2"), without_places("LOG10(A1)*3"));
        assert_ne!(without_places("SUM(A1)"), without_places("MAX(A1)"));
    }
}
