//! The conditional formats Excel 2007 adds to an `.xls` ([MS-XLS] 2.4.43, `CF12`): those with
//! icons, colour scales, data bars or a look Excel 2003 doesn't have, which `craft-xls` skips.
//!
//! The formulas and most of a look are stored as in the older rules, so they are not decoded
//! here: a small workbook with the same sheets and names, whose only contents are these rules
//! written as older ones, goes through `craft-xls`. The range of each says which rule it is.

use std::io::Read;

use gridcraft_core::RangeRef;
use gridcraft_model::{CfRule, CfValueKind, Color, CondFormat, Fill, PatternType, Style, Theme, Workbook};

use crate::xls_more::{Data, indexed};
use crate::{LeftOut, ReadReport};

/// Rules kept in a sheet: as many as rows the small workbook has to name them by.
const MAX_RULES: usize = 65_536;
const MAX_RANGES: usize = 4096;
/// The formulas of a rule: of the two of a comparison, or of each of its thresholds.
const MAX_FORMULAS: usize = 5;
const MAX_THEME: u64 = 4 << 20;

const ICON_SETS: [&str; 17] = [
    "3Arrows",
    "3ArrowsGray",
    "3Flags",
    "3TrafficLights1",
    "3TrafficLights2",
    "3Signs",
    "3Symbols",
    "3Symbols2",
    "4Arrows",
    "4ArrowsGray",
    "4RedToBlack",
    "4Rating",
    "4TrafficLights",
    "5Arrows",
    "5ArrowsGray",
    "5Rating",
    "5Quarters",
];

/// The cells of a conditional format, and the one its formulas are written for.
#[derive(Clone, Debug, Default)]
pub(crate) struct Place {
    base: [u16; 4],
    ranges: Vec<RangeRef>,
}

/// The cells a CondFmt or CondFmt12 record gives, from its bounding range on.
pub(crate) fn place(d: &mut Data<'_>) -> Option<Place> {
    let base = [d.u16()?, d.u16()?, d.u16()?, d.u16()?];
    let n = usize::from(d.u16()?).min(MAX_RANGES);
    let ranges = (0..n).map_while(|_| d.range()).collect();
    Some(Place { base, ranges })
}

/// Where a colour scale, a bar or an icon changes.
#[derive(Clone, Debug)]
enum Stop {
    Min,
    Max,
    Number(f64),
    Percent(f64),
    Percentile(f64),
    /// Any of the above given by a formula, by its place among those of the rule.
    Formula(usize),
}

/// A colour, before the theme of the workbook is known.
#[derive(Clone, Copy, Debug, Default)]
enum Paint {
    #[default]
    Auto,
    Indexed(u16),
    Rgb(u32),
    /// The colour of the theme and its tint, in thousandths.
    Theme(u8, i16),
}

#[derive(Clone, Debug)]
enum Kind {
    /// A comparison or a formula: what the older rules have too.
    Older,
    Scale(Vec<(Stop, Paint)>),
    Bar {
        min: Stop,
        max: Stop,
        color: Paint,
        show_value: bool,
    },
    Icons {
        set: &'static str,
        stops: Vec<Stop>,
        above: Vec<usize>,
        reverse: bool,
        show_value: bool,
    },
}

/// A CF12 record.
#[derive(Clone, Debug)]
pub(crate) struct Rule12 {
    place: Place,
    kind: Kind,
    operator: u8,
    /// Its look, as an older rule has it, and the colours that one can't say.
    look: Vec<u8>,
    background: Option<Paint>,
    foreground: Option<Paint>,
    letters: Option<Paint>,
    formulas: Vec<Vec<u8>>,
    priority: u16,
    stops: bool,
}

fn bytes(d: &mut Data<'_>, n: usize) -> Option<Vec<u8>> {
    (n <= d.left()).then(|| (0..n).map_while(|_| d.u8()).collect())
}

/// A rule, from a CF12 record. `None` for one that can't be read whole.
pub(crate) fn rule(d: &mut Data<'_>, place: &Place) -> Option<Rule12> {
    if place.ranges.is_empty() {
        return None;
    }
    d.skip(12)?;
    let (kind, operator) = (d.u8()?, d.u8()?);
    let (first, second) = (usize::from(d.u16()?), usize::from(d.u16()?));
    let size = d.u32()? as usize;
    let mut r = Rule12 {
        place: place.clone(),
        kind: Kind::Older,
        operator,
        look: vec![0; 6],
        background: None,
        foreground: None,
        letters: None,
        formulas: vec![],
        priority: 0,
        stops: false,
    };
    if size == 0 {
        d.skip(2)?;
    } else {
        let whole = bytes(d, size)?;
        look(&whole, &mut r)?;
    }
    r.formulas = vec![bytes(d, first)?, bytes(d, second)?];
    // A rule that is looked at only when a formula is true: no Excel writes them.
    if d.u16()? != 0 {
        return None;
    }
    r.stops = d.u8()? & 0x02 != 0;
    r.priority = d.u16()?;
    d.skip(2)?;
    let more = usize::from(d.u8()?);
    d.skip(more)?;
    r.kind = match kind {
        1 | 2 => return Some(r),
        3 => scale(d, &mut r.formulas)?,
        4 => bar(d, &mut r.formulas)?,
        6 => icons(d, &mut r.formulas)?,
        _ => return None,
    };
    Some(r)
}

/// Parts a look into what an older rule says of it and the colours after that.
fn look(whole: &[u8], r: &mut Rule12) -> Option<()> {
    let d = &mut Data::new(vec![whole]);
    let (flags, more) = (d.u32()?, d.u16()?);
    let has = |n: u32| flags & 1 << n != 0;
    if has(25) {
        if more & 1 != 0 {
            d.u16()?;
            d.string()?;
        } else {
            d.skip(2)?;
        }
    }
    for (bit, size) in [(26, 118), (27, 8), (28, 8), (29, 4), (30, 2)] {
        if has(bit) {
            d.skip(size)?;
        }
    }
    r.look = whole.get(..whole.len() - d.left())?.to_vec();
    if d.left() < 8 {
        return Some(());
    }
    d.skip(6)?;
    for _ in 0..d.u16()? {
        let (kind, size) = (d.u16()?, usize::from(d.u16()?));
        let own = bytes(d, size.checked_sub(4)?)?;
        let color = || {
            let d = &mut Data::new(vec![&own]);
            let (kind, tint, value) = (d.u16()?, d.u16()? as i16, d.u32()?);
            paint(kind.into(), value, f64::from(tint) / f64::from(i16::MAX))
        };
        match kind {
            4 => r.foreground = color(),
            5 => r.background = color(),
            13 => r.letters = color(),
            _ => {}
        }
    }
    Some(())
}

fn paint(kind: u32, value: u32, tint: f64) -> Option<Paint> {
    Some(match kind {
        0 => Paint::Auto,
        1 => Paint::Indexed(value as u16),
        2 => Paint::Rgb((value & 0xFF) << 16 | value & 0xFF00 | value >> 16 & 0xFF),
        3 => Paint::Theme(u8::try_from(value).ok().filter(|i| *i < 12)?, (tint.clamp(-1.0, 1.0) * 1000.0).round() as i16),
        _ => return None,
    })
}

/// A CFColor.
fn color(d: &mut Data<'_>) -> Option<Paint> {
    let (kind, value, tint) = (d.u32()?, d.u32()?, d.f64()?);
    paint(kind, value, tint)
}

/// A CFVO. Its formula, if it has one, goes after those of the rule.
fn stop(d: &mut Data<'_>, formulas: &mut Vec<Vec<u8>>) -> Option<Stop> {
    let kind = d.u8()?;
    let size = usize::from(d.u16()?);
    if size > 0 {
        let formula = bytes(d, size)?;
        // Without a number, which is what the model has of the others.
        if kind != 7 && kind != 1 {
            return None;
        }
        formulas.push(formula);
        return Some(Stop::Formula(formulas.len() - 1));
    }
    Some(match kind {
        2 => Stop::Min,
        3 => Stop::Max,
        1 => Stop::Number(d.f64()?),
        4 => Stop::Percent(d.f64()?),
        5 => Stop::Percentile(d.f64()?),
        _ => return None,
    })
}

/// A CFGradient: two or three stops, and the colour of each.
fn scale(d: &mut Data<'_>, formulas: &mut Vec<Vec<u8>>) -> Option<Kind> {
    formulas.clear();
    d.skip(3)?;
    let (stops, colors) = (d.u8()?, d.u8()?);
    d.skip(1)?;
    if stops != colors || !(2..=3).contains(&stops) {
        return None;
    }
    let mut at = vec![];
    for _ in 0..stops {
        at.push(stop(d, formulas)?);
        d.skip(8)?;
    }
    let mut out = vec![];
    for s in at {
        d.skip(8)?;
        out.push((s, color(d)?));
    }
    Some(Kind::Scale(out))
}

/// A CFDatabar. Its least and greatest lengths are always those of Excel 2007.
fn bar(d: &mut Data<'_>, formulas: &mut Vec<Vec<u8>>) -> Option<Kind> {
    formulas.clear();
    d.skip(3)?;
    let flags = d.u8()?;
    d.skip(2)?;
    let color = color(d)?;
    Some(Kind::Bar { min: stop(d, formulas)?, max: stop(d, formulas)?, color, show_value: flags & 0x02 != 0 })
}

/// A CFMultistate: the icon set and where each icon starts.
fn icons(d: &mut Data<'_>, formulas: &mut Vec<Vec<u8>>) -> Option<Kind> {
    formulas.clear();
    d.skip(3)?;
    let (n, set, flags) = (usize::from(d.u8()?), d.u8()?, d.u8()?);
    let set = *ICON_SETS.get(usize::from(set))?;
    if n != gridcraft_model::icon_count(set) {
        return None;
    }
    let (mut stops, mut above) = (vec![], vec![]);
    for i in 0..n {
        stops.push(stop(d, formulas)?);
        if d.u8()? == 0 {
            above.push(i);
        }
        d.skip(4)?;
    }
    Some(Kind::Icons { set, stops, above, reverse: flags & 0x04 != 0, show_value: flags & 0x01 == 0 })
}

/// The theme of the workbook, from its Theme record: that of Excel 2007, or its own in a package.
pub(crate) fn theme(d: &mut Data<'_>) -> Option<Theme> {
    d.skip(16)?;
    let own = bytes(d, d.left())?;
    let mut package = zip::ZipArchive::new(std::io::Cursor::new(own)).ok()?;
    let mut xml = vec![];
    package.by_name("theme/theme/theme1.xml").ok()?.take(MAX_THEME).read_to_end(&mut xml).ok()?;
    Some(crate::theme::read_theme(&crate::xml::parse(&xml).ok()?))
}

/// The colours of Excel 2007, in the order cells name them.
pub(crate) const OFFICE_2007: [u32; 12] =
    [0xFFFFFF, 0x000000, 0xEEECE1, 0x1F497D, 0x4F81BD, 0xC0504D, 0x9BBB59, 0x8064A2, 0x4BACC6, 0xF79646, 0x0000FF, 0x800080];

fn record(id: u16, body: &[u8], out: &mut Vec<u8>) {
    out.extend(id.to_le_bytes());
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(body);
}

fn words(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A workbook with the globals of `stream`, but for its texts and pictures, and a sheet for each
/// of its own with only `rules`, written as older ones. `None` if one is too long for that.
fn donor(stream: &[u8], rules: &[(String, Vec<Rule12>)]) -> Option<Vec<u8>> {
    let mut out = vec![];
    // Where the globals say each sheet starts, and its name.
    let mut sheets = vec![];
    let (mut at, mut skipping) = (0usize, false);
    loop {
        let [a, b, c, e] = *stream.get(at..at.checked_add(4)?)? else { return None };
        let (id, size) = (u16::from_le_bytes([a, b]), usize::from(u16::from_le_bytes([c, e])));
        let body = stream.get(at + 4..at + 4 + size)?;
        at += 4 + size;
        skipping = matches!(id, 0x00FC | 0x00FF | 0x00EB) || id == 0x003C && skipping;
        if skipping {
            continue;
        }
        if id == 0x0085 {
            let name = crate::xls_more::bound_sheet(&mut Data::new(vec![body])).map(|s| s.name);
            sheets.push((out.len() + 4, name));
        }
        record(id, body, &mut out);
        if id == 0x000A {
            break;
        }
    }
    for (place, name) in sheets {
        let at = u32::try_from(out.len()).ok()?;
        out.get_mut(place..place + 4)?.copy_from_slice(&at.to_le_bytes());
        record(0x0809, &words(&[0x0600, 0x0010, 0x0DBB, 0x07CC, 0, 0, 0, 0]), &mut out);
        let own = rules.iter().find(|(n, _)| Some(n) == name.as_ref()).map_or(&[][..], |(_, r)| r);
        for (row, r) in own.iter().enumerate().take(MAX_RULES) {
            for (column, formula) in r.formulas.iter().enumerate().take(MAX_FORMULAS) {
                let older = matches!(r.kind, Kind::Older);
                if formula.is_empty() || older && column > 0 {
                    continue;
                }
                let (row, column) = (row as u16, column as u16);
                record(0x01B0, &words(&[&[1, 2][..], &r.place.base, &[1, row, row, column, column]].concat()), &mut out);
                let second = r.formulas.get(1).filter(|_| older && r.operator != 0).map_or(&[][..], |f| f);
                let (kind, operator) = if older && r.operator != 0 { (1, r.operator) } else { (2, 0) };
                let mut body = vec![kind, operator];
                body.extend(words(&[u16::try_from(formula.len()).ok()?, u16::try_from(second.len()).ok()?]));
                body.extend(&r.look);
                body.extend(formula);
                body.extend(second);
                // No record is longer.
                if body.len() > 8224 {
                    return None;
                }
                record(0x01B1, &body, &mut out);
            }
        }
        record(0x000A, &[], &mut out);
    }
    craft_cfb::write_streams(craft_cfb::Version::V3, &[("Workbook", &out)]).ok()
}

/// Adds the rules of each sheet, by its name, to `wb`, and counts those that can't be read.
pub(crate) fn add(rules: Vec<(String, Vec<Rule12>)>, stream: &[u8], palette: &[u32], theme: &Theme, wb: &mut Workbook, report: &mut ReadReport) {
    if rules.iter().all(|(_, r)| r.is_empty()) {
        return;
    }
    let read = donor(stream, &rules).and_then(|b| craft_xls::read(&b).ok()).map(|r| r.workbook.sheets).unwrap_or_default();
    let color = |p: Paint| match p {
        Paint::Auto => Color::Auto,
        Paint::Indexed(i) => indexed(i, palette),
        Paint::Rgb(v) => Color::Rgb(v),
        // As the cells have them, which an `.xls` gives in colours of the palette.
        Paint::Theme(i, tint) => Color::Theme(i, tint).resolve(theme).map_or(Color::Auto, |[r, g, b]| Color::rgb(r, g, b)),
    };
    for (name, rules) in rules {
        let Some(sheet) = wb.sheet_index(&name).and_then(|si| wb.sheet_mut(si)) else { continue };
        let found = read.iter().find(|s| s.name == name).map_or(&[][..], |s| &s.conditional_formats);
        // By rule and by formula.
        let mut decoded = std::collections::HashMap::new();
        for c in found {
            if let Some(r) = c.ranges.first() {
                decoded.insert((r.first.row as usize, r.first.col as usize), crate::xls::cond_format_of(c, 0));
            }
        }
        for (row, r) in rules.into_iter().enumerate() {
            let formula = |i: usize| match &decoded.get(&(row, i))?.rule {
                CfRule::Expression { formula, .. } => Some(CfValueKind::Formula(formula.clone())),
                _ => None,
            };
            let value = |s: &Stop| {
                Some(match s {
                    Stop::Min => CfValueKind::Min,
                    Stop::Max => CfValueKind::Max,
                    Stop::Number(v) => CfValueKind::Number(*v),
                    Stop::Percent(v) => CfValueKind::Percent(*v),
                    Stop::Percentile(v) => CfValueKind::Percentile(*v),
                    Stop::Formula(i) => formula(*i)?,
                })
            };
            let rule = match &r.kind {
                Kind::Older => decoded.get(&(row, 0)).map(|c| {
                    let mut rule = c.rule.clone();
                    if let CfRule::CellIs { style, .. } | CfRule::Expression { style, .. } = &mut rule {
                        dress(style, &r, &color);
                    }
                    rule
                }),
                Kind::Scale(stops) => {
                    stops.iter().map(|(s, p)| Some((value(s)?, color(*p)))).collect::<Option<Vec<_>>>().map(|stops| CfRule::ColorScale { stops })
                }
                Kind::Bar { min, max, color: p, show_value } => value(min).zip(value(max)).map(|(min, max)| CfRule::DataBar {
                    min,
                    max,
                    color: color(*p),
                    gradient: true,
                    show_value: *show_value,
                    look: None,
                }),
                Kind::Icons { set, stops, above, reverse, show_value } => {
                    stops.iter().map(value).collect::<Option<Vec<_>>>().map(|thresholds| CfRule::IconSet {
                        set: set.to_string(),
                        thresholds,
                        reverse: *reverse,
                        show_value: *show_value,
                        icons: vec![],
                        above: above.clone(),
                    })
                }
            };
            // A comparison with two values that lost one is another rule.
            let whole = match &rule {
                Some(CfRule::CellIs { b, .. }) => b.is_some() || r.formulas.get(1).is_none_or(Vec::is_empty),
                r => r.is_some(),
            };
            match rule.filter(|_| whole) {
                Some(rule) => {
                    sheet.cond_formats.push(CondFormat { ranges: r.place.ranges, rule, priority: r.priority.into(), stop_if_true: r.stops })
                }
                None => report.leave(LeftOut::ConditionalFormats, 1),
            }
        }
    }
}

/// Gives a look the colours that an older rule had to take from the palette.
fn dress(style: &mut Style, r: &Rule12, color: &impl Fn(Paint) -> Color) {
    if let Some(p) = r.letters {
        style.font.color = color(p);
    }
    // With a colour and no word of its pattern, it is solid.
    let unsaid = r.look.get(2).is_some_and(|b| b & 1 != 0);
    if style.fill.pattern == PatternType::Solid || unsaid {
        // The background of a solid one is the colour that shows.
        if let Some(p) = r.background.or(r.foreground) {
            style.fill = Fill::solid(color(p));
        }
    } else {
        if let Some(p) = r.foreground {
            style.fill.fg = color(p);
        }
        if let Some(p) = r.background {
            style.fill.bg = color(p);
        }
    }
}
