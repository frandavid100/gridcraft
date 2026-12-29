//! Data validation and conditional formats: the conditions a cell's content is held against.
//!
//! OpenDocument puts a validation's name, and the style that holds a conditional format, on the
//! cells; the model has the ranges of each. LibreOffice writes its conditional formats by range
//! too (`calcext:conditional-formats`), and those come first where a sheet has them.

use std::collections::HashMap;

use craft_xml::El;
use gridcraft_core::{CellRef, RangeRef};
use gridcraft_model::{
    CfIcon, CfOperator, CfRule, CfValueKind, Color, CondFormat, DataBarAxis, DataBarDirection, DataBarLook, ErrorStyle, Formula, Sheet, Style,
    Validation, ValidationKind,
};

use super::formula::{Translator, Untranslated};
use super::{address_list, area, base_cell, rebase, style::Styles};
use crate::{LeftOut, ReadReport};

/// Rules kept for one sheet.
const MAX_RULES: usize = 65_536;
/// Ranges the conditional formats of one sheet hold: each rule of a format has all of its ranges.
const MAX_RULE_RANGES: usize = 1_000_000;

/// The cells that name each thing, as ranges.
#[derive(Default)]
pub(super) struct Areas {
    pub list: Vec<(String, Vec<RangeRef>)>,
    index: HashMap<String, usize>,
    /// The range that ended last of a name and columns.
    last: HashMap<(usize, u32, u32), usize>,
}

impl Areas {
    pub fn add(&mut self, name: &str, r: RangeRef) {
        let n = match self.index.get(name) {
            Some(n) => *n,
            None => {
                self.list.push((name.to_string(), vec![]));
                self.index.insert(name.to_string(), self.list.len() - 1);
                self.list.len() - 1
            }
        };
        let Some((_, ranges)) = self.list.get_mut(n) else { return };
        let key = (n, r.start.col, r.end.col);
        if let Some(above) = self.last.get(&key).and_then(|i| ranges.get_mut(*i)).filter(|a| a.end.row + 1 == r.start.row) {
            above.end.row = r.end.row;
            return;
        }
        ranges.push(r);
        self.last.insert(key, ranges.len() - 1);
    }
}

type Reading<T> = Result<T, Untranslated>;

/// A condition as `style:map` and `table:content-validation` write it.
#[derive(Debug, PartialEq)]
struct Condition {
    kind: ValidationKind,
    op: CfOperator,
    a: String,
    b: Option<String>,
}

/// `=1`, `!=[.A1]`, `<=2`: the operator and what follows it.
fn comparison(s: &str) -> Option<(CfOperator, &str)> {
    use CfOperator::*;
    [("!=", NotEqual), ("<>", NotEqual), ("<=", LessOrEqual), (">=", GreaterOrEqual), ("=", Equal), ("<", Less), (">", Greater)]
        .into_iter()
        .find_map(|(t, op)| Some((op, s.strip_prefix(t)?.trim())))
}

/// What the parentheses after `name` hold, when `s` is just that.
fn call<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    s.strip_prefix(name)?.trim().strip_prefix('(')?.strip_suffix(')').map(str::trim)
}

/// `s` split at the separators outside quotes and brackets.
fn split(s: &str, separators: &[char]) -> Vec<String> {
    let mut out = vec![String::new()];
    let (mut quote, mut depth) = (None, 0u32);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth = depth.saturating_sub(1),
            (None, _) if depth == 0 && separators.contains(&c) => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out.into_iter().map(|p| p.trim().to_string()).collect()
}

/// A text in quotes. LibreOffice does not double the quotes inside, so they need not be.
fn quoted(s: &str) -> Option<String> {
    let inner = s.trim().strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.replace("\"\"", "\""))
}

/// The two values of a `between(…)`.
fn pair(s: &str) -> Reading<(String, String)> {
    match split(s, &[',', ';']).as_slice() {
        [a, b] => Ok((a.clone(), b.clone())),
        _ => Err(Untranslated::Syntax),
    }
}

/// Formulas of one rule, written for `base` and wanted for `to`.
struct At<'a, 't> {
    tr: &'a mut Translator<'t>,
    base: CellRef,
    to: CellRef,
}

impl At<'_, '_> {
    fn formula(&mut self, text: &str) -> Reading<String> {
        let f: Formula = match self.tr.formula(text) {
            // LibreOffice writes a range it could not read as Excel had it, in small letters.
            Err(_) if text.contains('$') && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'$' | b':')) => {
                let f = Formula::new(&text.to_ascii_uppercase());
                if f.expr.is_some() { f } else { return Err(Untranslated::Syntax) }
            }
            f => f?,
        };
        if f.text.is_empty() { Err(Untranslated::Syntax) } else { Ok(rebase(f, self.base, self.to)) }
    }

    fn condition(&mut self, text: &str) -> Reading<Condition> {
        use ValidationKind::*;
        let text = text.trim();
        let text = ["of:", "oooc:", "msoxl:"].iter().find_map(|p| text.strip_prefix(p)).unwrap_or(text).trim();
        for name in ["is-true-formula", "cell-content-is-formula"] {
            if let Some(f) = call(text, name) {
                return Ok(Condition { kind: Custom, op: CfOperator::Between, a: self.formula(f)?, b: None });
            }
        }
        if let Some(list) = call(text, "cell-content-is-in-list") {
            return Ok(Condition { kind: List, op: CfOperator::Between, a: self.list(list)?, b: None });
        }
        let kinds = [("whole-number", Whole), ("decimal-number", Decimal), ("date", Date), ("time", Time)];
        let typed = kinds.iter().find_map(|(name, kind)| {
            let rest = text.strip_prefix("cell-content-is-")?.strip_prefix(name)?.strip_prefix("()")?.trim();
            Some((*kind, rest.strip_prefix("and").unwrap_or(rest).trim()))
        });
        let (kind, rest) = match typed {
            Some(typed) => typed,
            None if text.starts_with("cell-content-text-length") => (TextLength, text),
            None => (Any, text),
        };
        for (name, op) in [("is-between", CfOperator::Between), ("is-not-between", CfOperator::NotBetween)] {
            let subject = if kind == TextLength { "cell-content-text-length-" } else { "cell-content-" };
            if let Some(args) = rest.strip_prefix(subject).and_then(|r| call(r, name)) {
                let (a, b) = pair(args)?;
                return Ok(Condition { kind, op, a: self.formula(&a)?, b: Some(self.formula(&b)?) });
            }
        }
        let subject = if kind == TextLength { "cell-content-text-length()" } else { "cell-content()" };
        let (op, value) = rest.strip_prefix(subject).and_then(|r| comparison(r.trim())).ok_or(Untranslated::Syntax)?;
        Ok(Condition { kind, op, a: self.formula(value)?, b: None })
    }

    /// A list's source as the model has it: the entries in quotes, or a formula.
    fn list(&mut self, text: &str) -> Reading<String> {
        let entries = split(text, &[';']);
        if entries.len() == 1 && quoted(text).is_none() && text.parse::<f64>().is_err() {
            return Ok(format!("={}", self.formula(text)?));
        }
        let entries: Vec<String> = entries.iter().map(|e| quoted(e).unwrap_or_else(|| e.clone())).collect();
        // Excel separates the entries with commas, and has no way to write one inside an entry.
        if entries.iter().any(|e| e.contains(',')) {
            return Err(Untranslated::Syntax);
        }
        Ok(format!("\"{}\"", entries.join(",").replace('"', "\"\"")))
    }
}

fn paragraphs(e: &El) -> String {
    let mut out = String::new();
    for (i, p) in e.children("text:p").enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&super::content::plain_text(p));
    }
    out
}

/// The document's `table:content-validation`s, for the cells of a sheet that name them.
pub(super) fn validations(parts: &[El], areas: Areas, sheet: &mut Sheet, tr: &mut Translator<'_>, report: &mut ReadReport) {
    if areas.list.is_empty() {
        return;
    }
    let known: HashMap<&str, &El> = parts
        .iter()
        .filter(|e| e.name == "table:content-validations")
        .flat_map(|e| e.children("table:content-validation"))
        .filter_map(|e| Some((e.attr("table:name")?, e)))
        .collect();
    for (name, ranges) in areas.list {
        let (Some(e), Some(to)) = (known.get(name.as_str()), RangeRef::top_left(&ranges)) else { continue };
        let base = e.attr("table:base-cell-address").and_then(base_cell).unwrap_or(to);
        let mut v = Validation { show_input: false, show_error: false, ..Validation::default() };
        if let Some(c) = e.attr("table:condition").filter(|c| !c.is_empty()) {
            match (At { tr, base, to }).condition(c) {
                Ok(c) => (v.kind, v.op, v.f1, v.f2) = (c.kind, c.op, c.a, c.b),
                Err(_) => {
                    report.leave(LeftOut::Validations, 1);
                    continue;
                }
            }
        }
        v.ranges = ranges;
        v.allow_blank = e.attr("table:allow-empty-cell") != Some("false");
        v.in_cell_dropdown = e.attr("table:display-list") != Some("none");
        let shown = |m: &El| m.attr("table:display") == Some("true");
        let title = |m: &El| m.attr("table:title").unwrap_or_default().to_string();
        if let Some(m) = e.child("table:help-message") {
            (v.show_input, v.input_title, v.input_message) = (shown(m), title(m), paragraphs(m));
        }
        if let Some(m) = e.child("table:error-message") {
            (v.show_error, v.error_title, v.error_message) = (shown(m), title(m), paragraphs(m));
            v.error_style = match m.attr("table:message-type") {
                Some("warning") => ErrorStyle::Warning,
                Some("information") => ErrorStyle::Information,
                _ => ErrorStyle::Stop,
            };
        }
        if sheet.validations.len() < MAX_RULES {
            sheet.validations.push(v);
        }
    }
}

/// A sheet's conditional formats: LibreOffice's own list, else those of the cells' styles.
pub(super) fn conditional(parts: &[El], styled: Areas, sheet: &mut Sheet, styles: &Styles, tr: &mut Translator<'_>, report: &mut ReadReport) {
    let mut room = MAX_RULE_RANGES;
    let mut lists = parts.iter().filter(|e| e.name == "calcext:conditional-formats").peekable();
    if lists.peek().is_none() {
        for (name, ranges) in styled.list {
            let Some(to) = RangeRef::top_left(&ranges) else { continue };
            for m in styles.conditions(&name) {
                let base = m.base_cell.as_deref().and_then(base_cell).unwrap_or(to);
                let rule = (At { tr, base, to }).condition(&m.condition).map(|c| {
                    let style = Box::new(styles.differential(&m.apply));
                    match c.kind {
                        ValidationKind::Custom => CfRule::Expression { formula: c.a, style },
                        _ => CfRule::CellIs { op: c.op, a: c.a, b: c.b, style },
                    }
                });
                push(sheet, &ranges, rule, &mut room, report);
            }
        }
        return;
    }
    for f in lists.flat_map(|l| l.children("calcext:conditional-format")) {
        let ranges: Vec<RangeRef> =
            f.attr("calcext:target-range-address").map(address_list).unwrap_or_default().into_iter().filter_map(area).map(|(_, r)| r).collect();
        let Some(to) = RangeRef::top_left(&ranges) else { continue };
        for e in f.elements() {
            // The formulas are for the first row and column of all the ranges, whatever
            // `calcext:base-cell-address` says: that is one of the ranges' own first cells.
            let mut at = At { tr, base: to, to };
            let rule = match e.name.as_str() {
                "calcext:condition" => {
                    let style = e.attr("calcext:apply-style-name").map(|n| styles.differential(n)).unwrap_or_default();
                    at.rule(e.attr("calcext:value").unwrap_or_default(), style)
                }
                "calcext:date-is" => {
                    let style = e.attr("calcext:style").map(|n| styles.differential(n)).unwrap_or_default();
                    at.date(e.attr("calcext:date").unwrap_or_default(), style)
                }
                "calcext:color-scale" => at.color_scale(e),
                "calcext:data-bar" => at.data_bar(e),
                "calcext:icon-set" => at.icon_set(e),
                _ => Err(Untranslated::Syntax),
            };
            push(sheet, &ranges, rule, &mut room, report);
        }
    }
}

fn push(sheet: &mut Sheet, ranges: &[RangeRef], rule: Reading<CfRule>, room: &mut usize, report: &mut ReadReport) {
    match rule {
        Ok(rule) if sheet.cond_formats.len() < MAX_RULES && ranges.len() <= *room => {
            *room -= ranges.len();
            let priority = sheet.cond_formats.len() as u32 + 1;
            sheet.cond_formats.push(CondFormat { ranges: ranges.to_vec(), rule, priority, stop_if_true: false });
        }
        _ => report.leave(LeftOut::ConditionalFormats, 1),
    }
}

impl At<'_, '_> {
    /// `calcext:value` of a condition.
    fn rule(&mut self, value: &str, style: Style) -> Reading<CfRule> {
        let (value, style) = (value.trim(), Box::new(style));
        if let Some((op, v)) = comparison(value) {
            return Ok(CfRule::CellIs { op, a: self.formula(v)?, b: None, style });
        }
        for (name, op) in [("between", CfOperator::Between), ("not-between", CfOperator::NotBetween)] {
            if let Some(args) = call(value, name) {
                let (a, b) = pair(args)?;
                return Ok(CfRule::CellIs { op, a: self.formula(&a)?, b: Some(self.formula(&b)?), style });
            }
        }
        for name in ["formula-is", "is-true-formula"] {
            if let Some(f) = call(value, name) {
                return Ok(CfRule::Expression { formula: self.formula(f)?, style });
            }
        }
        for name in ["contains-text", "not-contains-text", "begins-with", "ends-with"] {
            let Some(arg) = call(value, name) else { continue };
            return Ok(match (name, quoted(arg)) {
                ("contains-text", Some(text)) => CfRule::ContainsText { text, style },
                ("not-contains-text", Some(text)) => CfRule::NotContainsText { text, style },
                ("begins-with", Some(text)) => CfRule::BeginsWith { text, style },
                (_, Some(text)) => CfRule::EndsWith { text, style },
                // The text of another cell: as Excel writes these rules in full.
                (_, None) => {
                    let (x, cell) = (self.formula(arg)?, self.to.a1());
                    let formula = match name {
                        "contains-text" => format!("NOT(ISERROR(SEARCH({x},{cell})))"),
                        "not-contains-text" => format!("ISERROR(SEARCH({x},{cell}))"),
                        "begins-with" => format!("LEFT({cell},LEN({x}))={x}"),
                        _ => format!("RIGHT({cell},LEN({x}))={x}"),
                    };
                    CfRule::Expression { formula, style }
                }
            });
        }
        for (name, bottom, percent) in
            [("top-elements", false, false), ("bottom-elements", true, false), ("top-percent", false, true), ("bottom-percent", true, true)]
        {
            if let Some(n) = call(value, name) {
                let rank = n.parse::<f64>().ok().filter(|n| (1.0..=1e6).contains(n)).ok_or(Untranslated::Syntax)? as u32;
                return Ok(CfRule::Top10 { bottom, percent, rank, style });
            }
        }
        let average = |below, equal, style| CfRule::AboveAverage { below, equal, std_dev: 0, style };
        Ok(match value {
            "duplicate" => CfRule::Duplicate { style },
            "unique" => CfRule::Unique { style },
            "is-error" => CfRule::Errors { style },
            "is-no-error" => CfRule::NoErrors { style },
            "above-average" => average(false, false, style),
            "below-average" => average(true, false, style),
            "above-equal-average" => average(false, true, style),
            "below-equal-average" => average(true, true, style),
            _ => return Err(Untranslated::Syntax),
        })
    }

    fn date(&mut self, period: &str, style: Style) -> Reading<CfRule> {
        let style = Box::new(style);
        let period = match period {
            "today" => "today",
            "yesterday" => "yesterday",
            "tomorrow" => "tomorrow",
            "last-7-days" => "last7Days",
            "last-week" => "lastWeek",
            "this-week" => "thisWeek",
            "next-week" => "nextWeek",
            "last-month" => "lastMonth",
            "this-month" => "thisMonth",
            "next-month" => "nextMonth",
            year => {
                let years = match year {
                    "last-year" => "-1",
                    "this-year" => "",
                    "next-year" => "+1",
                    _ => return Err(Untranslated::Syntax),
                };
                let cell = self.to.a1();
                return Ok(CfRule::Expression { formula: format!("AND(ISNUMBER({cell}),YEAR({cell})=YEAR(TODAY()){years})"), style });
            }
        };
        Ok(CfRule::TimePeriod { period: period.into(), style })
    }

    fn entry(&mut self, e: &El) -> Reading<CfValueKind> {
        let value = e.attr("calcext:value").unwrap_or_default().trim();
        let kind = e.attr("calcext:type").unwrap_or("number");
        Ok(match kind {
            "minimum" | "auto-minimum" => CfValueKind::Min,
            "maximum" | "auto-maximum" => CfValueKind::Max,
            "formula" => CfValueKind::Formula(self.formula(value)?),
            _ => match value.parse::<f64>().ok().filter(|n| n.is_finite()) {
                Some(n) if kind == "percent" => CfValueKind::Percent(n),
                Some(n) if kind == "percentile" => CfValueKind::Percentile(n),
                Some(n) => CfValueKind::Number(n),
                None => CfValueKind::Formula(self.formula(value)?),
            },
        })
    }

    fn color_scale(&mut self, e: &El) -> Reading<CfRule> {
        let mut stops = vec![];
        for s in e.children("calcext:color-scale-entry") {
            let color = s.attr("calcext:color").and_then(craft_odf::units::rgb).ok_or(Untranslated::Syntax)?;
            stops.push((self.entry(s)?, Color::Rgb(color)));
        }
        if matches!(stops.len(), 2 | 3) { Ok(CfRule::ColorScale { stops }) } else { Err(Untranslated::Syntax) }
    }

    /// The entries of a data bar or icon set, and whether the cells keep showing their value.
    fn entries(&mut self, e: &El) -> Reading<(Vec<CfValueKind>, bool)> {
        let mut entries = vec![];
        let mut value = e.attr("calcext:show-value") != Some("false");
        for s in e.elements().filter(|s| matches!(s.name.as_str(), "calcext:formatting-entry" | "calcext:data-bar-entry")) {
            value &= s.attr("calcext:show-value") != Some("false");
            entries.push(self.entry(s)?);
        }
        Ok((entries, value))
    }

    fn data_bar(&mut self, e: &El) -> Reading<CfRule> {
        let (entries, show_value) = self.entries(e)?;
        let [min, max] = <[CfValueKind; 2]>::try_from(entries).map_err(|_| Untranslated::Syntax)?;
        let color = e.attr("calcext:positive-color").and_then(craft_odf::units::rgb).unwrap_or(0x0055_90D0);
        let rgb = |n: &str| e.attr(n).and_then(craft_odf::units::rgb).map(Color::Rgb);
        let length = |n: &str, or: f64| e.attr(n).and_then(|v| v.trim_end_matches('%').parse::<f64>().ok()).unwrap_or(or).clamp(0.0, 100.0) as u8;
        let auto = |i: usize, ty: &str| {
            let mut entries = e.elements().filter(|s| matches!(s.name.as_str(), "calcext:formatting-entry" | "calcext:data-bar-entry"));
            entries.nth(i).is_some_and(|s| s.attr("calcext:type") == Some(ty))
        };
        let look = DataBarLook {
            min_length: length("calcext:min-length", 0.0),
            max_length: length("calcext:max-length", 100.0),
            border: None,
            negative: rgb("calcext:negative-color").or(Some(Color::Rgb(0xFF_0000))),
            negative_border: None,
            axis: match e.attr("calcext:axis-position") {
                Some("middle") => DataBarAxis::Middle,
                Some("none") => DataBarAxis::None,
                _ => DataBarAxis::Automatic,
            },
            axis_color: rgb("calcext:axis-color").unwrap_or(Color::Rgb(0)),
            direction: DataBarDirection::Context,
            auto_min: auto(0, "auto-minimum"),
            auto_max: auto(1, "auto-maximum"),
        };
        Ok(CfRule::DataBar {
            min,
            max,
            color: Color::Rgb(color),
            gradient: e.attr("calcext:gradient") != Some("false"),
            show_value,
            look: Some(Box::new(look)),
        })
    }

    fn icon_set(&mut self, e: &El) -> Reading<CfRule> {
        let set = e.attr("calcext:icon-set-type").ok_or(Untranslated::Syntax)?.to_string();
        let (thresholds, show_value) = self.entries(e)?;
        if !(3..=5).contains(&thresholds.len()) || !set.starts_with(&thresholds.len().to_string()) {
            return Err(Untranslated::Syntax);
        }
        let own: Vec<CfIcon> = e
            .children("calcext:custom-iconset")
            .map(|c| {
                let index = c.attr("calcext:custom-iconset-index").and_then(|i| i.parse().ok()).filter(|i| *i < 5);
                let set = index.and(c.attr("calcext:custom-iconset-name")).unwrap_or(CfIcon::NO_ICONS);
                CfIcon { set: set.to_string(), index: index.unwrap_or(0) }
            })
            .collect();
        if !own.is_empty() && own.len() != thresholds.len() {
            return Err(Untranslated::Syntax);
        }
        // The icons of the set itself, in order or backwards, are not a choice.
        let is = |order: &mut dyn Iterator<Item = usize>| own.iter().map(|i| (i.set.as_str(), i.index)).eq(order.map(|i| (set.as_str(), i)));
        let backwards = !own.is_empty() && is(&mut (0..thresholds.len()).rev());
        let icons = if backwards || is(&mut (0..thresholds.len())) { vec![] } else { own };
        let reverse = backwards != (e.attr("calcext:reverse") == Some("true"));
        Ok(CfRule::IconSet { set, thresholds, reverse, show_value, icons, above: vec![] })
    }
}
