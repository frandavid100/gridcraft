//! The form controls of a sheet. Its `office:forms` has what they are, and its drawings where.

use craft_xml::El;
use gridcraft_core::{RangeRef, Value, quote_sheet};
use gridcraft_model::{Anchor, CONTROL_MAX, Color, ControlKind, FormControl, KeptControl, KeptControlKind, KeptObject, ShapeTextAlign, Workbook};

use super::pivot::place;
use super::style::Styles;

/// How many entries of a list are looked at for the one it has chosen.
const MAX_ENTRIES: u32 = 10_000;

pub(super) enum Control {
    /// A button, a slider or a spin button.
    Whole(FormControl),
    /// One that is only shown.
    Shown(KeptObject),
}

/// The control a `draw:control` places on a sheet, if it is of a kind that can be shown.
pub(super) fn read(
    e: &El,
    forms: &[El],
    anchor: Anchor,
    wb: &Workbook,
    sheets: &std::collections::HashMap<String, String>,
    styles: &Styles,
) -> Option<Control> {
    let id = e.attr("draw:control")?;
    let f = forms.iter().find_map(|f| named(f, id, 0))?;
    let print = f.attr("form:printable") != Some("false");
    let label = f.attr("form:label").unwrap_or_default().to_string();
    // The cells an attribute names, as reference text.
    let cells = |name: &str| {
        let (si, r) = place(f.attr(name)?, wb, sheets)?;
        Some((si, r, reference(&wb.sheet(si)?.name, r)))
    };
    let linked = cells("form:linked-cell").and_then(|(si, r, text)| Some((wb.sheet(si)?.value(r.start).scalar(), text)));
    let whole = |kind| FormControl {
        kind,
        anchor,
        name: f.attr("form:name").unwrap_or_default().chars().take(255).collect(),
        text: label.chars().take(1_024).collect(),
        link: linked.as_ref().map(|(_, l)| l.clone()),
        print,
        ..FormControl::default()
    };

    let kind = match f.name.as_str() {
        "form:button" => return Some(Control::Whole(FormControl { link: None, ..whole(ControlKind::Button) })),
        "form:value-range" => {
            let number = |name: &str, otherwise: u32| match f.attr(name) {
                None => Some(otherwise),
                // One with other numbers is not one of these.
                Some(v) => v.parse::<u32>().ok().filter(|v| *v <= CONTROL_MAX),
            };
            let spin = f.attr("form:control-implementation").is_some_and(|i| i.ends_with("SpinButton"));
            let (min, max) = (number("form:min-value", 0)?, number("form:max-value", 100)?);
            if min >= max {
                return None;
            }
            let step = number("form:step-size", 1)?.clamp(1, max - min);
            let mut c = FormControl {
                min,
                max,
                step,
                page: number("form:page-step-size", 10)?.max(step),
                horizontal: spin || f.attr("form:orientation") != Some("vertical"),
                text: String::new(),
                ..whole(if spin { ControlKind::Spin } else { ControlKind::Slider })
            };
            c.value = c.snap(f64::from(number("form:value", min).unwrap_or(min)));
            return Some(Control::Whole(c));
        }
        "form:checkbox" => KeptControlKind::CheckBox,
        "form:radio" => KeptControlKind::Radio,
        "form:listbox" | "form:combobox" if f.attr("form:dropdown") == Some("true") => KeptControlKind::DropDown,
        "form:listbox" => KeptControlKind::List,
        "form:frame" => KeptControlKind::GroupBox,
        "form:fixed-text" => KeptControlKind::Label,
        _ => return None,
    };

    let (font, align, _) = styles.drawn_text(e.attr("draw:style-name"), [e.attr("draw:text-style-name"), None], None);
    let mut c = KeptControl {
        kind,
        text: label.chars().take(1_024).collect(),
        font: Some(font.name.to_string()),
        size: font.size as f32,
        color: Some(font.color).filter(|c| *c != Color::Auto),
        align: match align.as_deref() {
            Some("center") => ShapeTextAlign::Center,
            Some("end" | "right") => ShapeTextAlign::Right,
            _ => ShapeTextAlign::Left,
        },
        link: None,
        items: None,
        state: 0,
        top: 0,
        first: false,
    };
    match kind {
        KeptControlKind::DropDown | KeptControlKind::List => {
            let items = cells("form:source-cell-range");
            c.items = items.as_ref().map(|(_, _, text)| text.clone());
            let own = f.attr("form:value").or_else(|| f.attr("form:current-value")).map(Value::text);
            match linked {
                // The cell has which entry it is, as in Excel, or the entry itself.
                Some((v @ (Value::Number(_) | Value::Empty), text)) if f.name == "form:listbox" => {
                    let entry = if let Value::Number(n) = v { n.clamp(0.0, 1e6) as u32 } else { 0 };
                    (c.link, c.state) = (Some(text), entry);
                }
                linked => {
                    let chosen = linked.map(|(v, _)| v).filter(|v| !v.is_empty()).or(own);
                    if let (Some(chosen), Some((si, r, _))) = (chosen, items) {
                        let shown = chosen.to_text().unwrap_or_default();
                        let rows = r.start.row..=r.end.row.min(r.start.row.saturating_add(MAX_ENTRIES));
                        let is = |row: &u32| {
                            let at = gridcraft_core::CellRef::new(*row, r.start.col);
                            wb.sheet(si).is_some_and(|s| s.value(at).scalar().to_text().is_ok_and(|t| t == shown))
                        };
                        c.state = rows.clone().find(is).map_or(0, |row| row - r.start.row + 1);
                    }
                }
            }
        }
        KeptControlKind::CheckBox | KeptControlKind::Radio => {
            c.state = match f.attr("form:current-state").or_else(|| f.attr("form:state")) {
                Some("checked") => 1,
                Some("unknown") => 2,
                _ => u32::from(f.attr("form:current-selected").or_else(|| f.attr("form:selected")) == Some("true")),
            };
            let states = |v: &Value| if kind == KeptControlKind::Radio { v.is_number() } else { v.is_empty() || matches!(v, Value::Bool(_)) };
            c.link = linked.filter(|(v, _)| states(v)).map(|(_, l)| l);
        }
        _ => {}
    }
    Some(Control::Shown(KeptObject {
        element: KeptObject::NEW,
        anchor,
        read: anchor,
        parts: vec![],
        over: true,
        print,
        control: Some(Box::new(c)),
        slicer: None,
    }))
}

/// The control of a form that has this id.
fn named<'a>(e: &'a El, id: &str, depth: usize) -> Option<&'a El> {
    if depth > 32 {
        return None;
    }
    e.elements().find_map(|k| {
        let its = k.attr("form:id").or_else(|| k.attr("xml:id"));
        if its == Some(id) { Some(k) } else { named(k, id, depth + 1) }
    })
}

fn reference(sheet: &str, r: RangeRef) -> String {
    let cell = |c: gridcraft_core::CellRef| format!("${}${}", gridcraft_core::col_to_letters(c.col), c.row + 1);
    let sheet = quote_sheet(sheet);
    if r.start == r.end { format!("{sheet}!{}", cell(r.start)) } else { format!("{sheet}!{}:{}", cell(r.start), cell(r.end)) }
}
