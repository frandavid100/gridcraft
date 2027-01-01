//! Splitters, combiners, replacers and comparers: the functions table steps take as arguments.

use std::rc::Rc;

use super::super::eval::{Ev, MAX_LIST, limit};
use super::super::value::{MError, MResult, MValue, equal, sort_order};
use super::text::replace_text;
use super::{Args, cant, folded, long_text};

pub fn call(ev: &mut Ev<'_, '_>, name: &str, a: &Args<'_>) -> MResult<Option<MValue>> {
    let r = match name {
        "Splitter.SplitTextByDelimiter"
        | "Splitter.SplitTextByEachDelimiter"
        | "Splitter.SplitTextByPositions"
        | "Splitter.SplitTextByLengths"
        | "Splitter.SplitTextByAnyDelimiter"
        | "Splitter.SplitTextByCharacterTransition"
        | "Splitter.SplitTextByRanges"
        | "Splitter.SplitTextByRepeatedLengths"
        | "Splitter.SplitTextByWhitespace"
        | "Splitter.SplitByNothing"
        | "Combiner.CombineTextByDelimiter" => MValue::bound(&format!("{name}#apply"), a.v.clone()),
        "Splitter.SplitTextByDelimiter#apply" => split_apply(a, Split::Delimiter)?,
        "Splitter.SplitTextByEachDelimiter#apply" => split_apply(a, Split::Each)?,
        "Splitter.SplitTextByPositions#apply" => split_apply(a, Split::Positions)?,
        "Splitter.SplitTextByLengths#apply" => split_apply(a, Split::Lengths)?,
        "Splitter.SplitTextByAnyDelimiter#apply" => split_apply(a, Split::Any)?,
        "Splitter.SplitTextByRanges#apply" => split_apply(a, Split::Ranges)?,
        "Splitter.SplitTextByRepeatedLengths#apply" => split_apply(a, Split::Repeated)?,
        "Splitter.SplitTextByWhitespace#apply" => split_apply(a, Split::Whitespace)?,
        "Splitter.SplitTextByCharacterTransition#apply" => by_transition(ev, a)?,
        "Splitter.SplitByNothing#apply" => MValue::list(vec![a.v.last().cloned().unwrap_or(MValue::Null)]),
        "Combiner.CombineTextByDelimiter#apply" => {
            let delim = a.text(0)?;
            let MValue::List(l) = a.v.last().cloned().unwrap_or(MValue::Null) else {
                return Err(cant(a.v.last().unwrap_or(&MValue::Null), "List"));
            };
            let mut parts = Vec::with_capacity(l.len());
            for v in l.iter() {
                match ev.force(v.clone())? {
                    MValue::Null => parts.push(String::new()),
                    MValue::Text(t) => parts.push(t.to_string()),
                    other => return Err(cant(&other, "Text")),
                }
            }
            long_text(parts.join(&delim))?
        }
        "Replacer.ReplaceText" => replace_text(a.at(0), a.at(1), a.at(2))?,
        "Replacer.ReplaceValue" => {
            if equal(a.at(0), a.at(1)) {
                a.at(2).clone()
            } else {
                a.at(0).clone()
            }
        }
        "Comparer.Ordinal" | "Comparer.OrdinalIgnoreCase" | "Value.Compare" => {
            let fold = name == "Comparer.OrdinalIgnoreCase";
            let o = sort_order(&folded(a.at(0), fold), &folded(a.at(1), fold));
            MValue::Number(o as i8 as f64)
        }
        _ => return Ok(None),
    };
    Ok(Some(r))
}

#[derive(Clone, Copy)]
pub enum Split {
    Delimiter,
    Each,
    Positions,
    Lengths,
    Any,
    Ranges,
    Repeated,
    Whitespace,
}

/// A splitter applied to its input (the last argument; the splitter's settings come first).
pub fn split_apply(a: &Args<'_>, kind: Split) -> MResult<MValue> {
    let input = a.v.last().cloned().unwrap_or(MValue::Null);
    let cfg = Args { name: a.name, v: a.v.get(..a.v.len().saturating_sub(1)).unwrap_or(&[]).to_vec() };
    let text = match &input {
        MValue::Null => return Ok(MValue::list(vec![MValue::Null])),
        MValue::Text(t) => t.clone(),
        other => return Err(cant(other, "Text")),
    };
    let parts: Vec<String> = match kind {
        Split::Delimiter => {
            let d = cfg.text(0)?;
            if d.is_empty() {
                return Err(MError::expr("The delimiter can't be empty."));
            }
            if is_csv(cfg.at(1)) { split_quoted(&text, &[d], false) } else { text.split(&*d).map(str::to_string).collect() }
        }
        Split::Each => {
            let delims = super::names_of(cfg.at(0))?;
            let from_end = matches!(cfg.at(2), MValue::Logical(true));
            let mut parts: Vec<String> = Vec::new();
            let mut rest = text.to_string();
            for d in delims.iter().filter(|d| !d.is_empty()) {
                let at = if from_end { rest.rfind(&**d) } else { rest.find(&**d) };
                let Some(p) = at else { break };
                let (head, tail) = (rest.get(..p).unwrap_or("").to_string(), rest.get(p + d.len()..).unwrap_or("").to_string());
                if from_end {
                    parts.insert(0, tail);
                    rest = head;
                } else {
                    parts.push(head);
                    rest = tail;
                }
            }
            if from_end {
                parts.insert(0, rest);
            } else {
                parts.push(rest);
            }
            parts
        }
        Split::Any => {
            let delims: Vec<Rc<str>> = super::names_of(cfg.at(0))?.into_iter().filter(|d| !d.is_empty()).collect();
            let from_end = matches!(cfg.at(2), MValue::Logical(true));
            let split = |t: &str, d: &[Rc<str>]| if is_csv(cfg.at(1)) { split_quoted(t, d, from_end) } else { split_any(t, d) };
            if from_end {
                // From the end: the text and the delimiters read backwards.
                let back = |s: &str| s.chars().rev().collect::<String>();
                let delims: Vec<Rc<str>> = delims.iter().map(|d| back(d).into()).collect();
                let mut parts: Vec<String> = split(&back(&text), &delims).iter().map(|p| back(p)).collect();
                parts.reverse();
                parts
            } else {
                split(&text, &delims)
            }
        }
        Split::Whitespace => {
            if is_csv(cfg.at(0)) {
                let blanks: Vec<Rc<str>> = [" ", "\t", "\r", "\n", "\u{a0}"].iter().map(|s| Rc::from(*s)).collect();
                split_quoted(&text, &blanks, false).into_iter().filter(|p| !p.is_empty()).collect()
            } else {
                text.split_whitespace().map(str::to_string).collect()
            }
        }
        Split::Positions | Split::Lengths | Split::Ranges | Split::Repeated => {
            let u: Vec<u16> = text.encode_utf16().collect();
            let len = u.len();
            let mut cuts: Vec<(usize, usize)> = match kind {
                Split::Positions => {
                    let at = counts(cfg.list(0)?.iter())?;
                    at.iter().enumerate().map(|(i, p)| (*p, at.get(i + 1).copied().unwrap_or(len))).collect()
                }
                Split::Lengths => {
                    let mut at = 0usize;
                    let mut cuts = Vec::new();
                    for n in counts(cfg.list(0)?.iter())? {
                        cuts.push((at, at.saturating_add(n)));
                        at = at.saturating_add(n);
                    }
                    cuts
                }
                Split::Ranges => {
                    let mut cuts = Vec::new();
                    for r in cfg.list(0)?.iter() {
                        let MValue::List(l) = r else { return Err(cant(r, "List")) };
                        let n = counts(l.iter().filter(|v| !v.is_null()))?;
                        let from = n.first().copied().ok_or_else(|| cant(r, "List"))?;
                        cuts.push((from, n.get(1).map_or(len, |n| from.saturating_add(*n))));
                    }
                    cuts
                }
                _ => {
                    let n = cfg.count(0)?;
                    if n == 0 {
                        return Err(cant(cfg.at(0), "Number"));
                    }
                    (0..len.div_ceil(n)).map(|i| (i * n, i * n + n)).collect()
                }
            };
            let from_end = matches!(cfg.at(1), MValue::Logical(true));
            for (s, e) in &mut cuts {
                *s = (*s).min(len);
                *e = (*e).clamp(*s, len);
                if from_end {
                    (*s, *e) = (len - *e, len - *s);
                }
            }
            if from_end {
                cuts.reverse();
            }
            cuts.into_iter().map(|(s, e)| String::from_utf16_lossy(u.get(s..e).unwrap_or(&[]))).collect()
        }
    };
    if parts.len() > MAX_LIST {
        return Err(limit("The text splits into too many parts."));
    }
    Ok(MValue::list(parts.into_iter().map(MValue::text).collect()))
}

fn is_csv(quote_style: &MValue) -> bool {
    matches!(quote_style, MValue::Number(n) if *n == 1.0)
}

fn counts<'v>(l: impl Iterator<Item = &'v MValue>) -> MResult<Vec<usize>> {
    l.map(|x| match x {
        MValue::Number(n) if *n >= 0.0 && n.fract() == 0.0 => Ok(*n as usize),
        other => Err(cant(other, "Number")),
    })
    .collect()
}

/// The text after the first of the delimiters it starts with.
fn after_any<'t>(text: &'t str, delims: &[Rc<str>]) -> Option<&'t str> {
    delims.iter().find_map(|d| text.strip_prefix(&**d))
}

fn split_any(text: &str, delims: &[Rc<str>]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some(r) = after_any(rest, delims) {
            out.push(std::mem::take(&mut cur));
            rest = r;
        } else {
            cur.push(c);
            rest = rest.get(c.len_utf8()..).unwrap_or("");
        }
    }
    out.push(cur);
    out
}

/// Cut between a character `before` takes and a following one that `after` takes; each is a list
/// of characters or a condition.
fn by_transition(ev: &mut Ev<'_, '_>, a: &Args<'_>) -> MResult<MValue> {
    let text = match a.at(2) {
        MValue::Null => return Ok(MValue::list(vec![MValue::Null])),
        MValue::Text(t) => t.clone(),
        other => return Err(cant(other, "Text")),
    };
    let mut takes = |set: &MValue, c: char| -> MResult<bool> {
        let c = MValue::text(c.to_string());
        Ok(match set {
            MValue::List(l) => l.iter().any(|x| equal(x, &c)),
            f => matches!(ev.call1(f, c)?, MValue::Logical(true)),
        })
    };
    let mut parts = vec![];
    let mut cur = String::new();
    let mut last = None;
    for c in text.chars() {
        if let Some(l) = last
            && takes(a.at(0), l)?
            && takes(a.at(1), c)?
        {
            parts.push(MValue::text(std::mem::take(&mut cur)));
        }
        cur.push(c);
        last = Some(c);
    }
    parts.push(MValue::text(cur));
    if parts.len() > MAX_LIST {
        return Err(limit("The text splits into too many parts."));
    }
    Ok(MValue::list(parts))
}

/// Splits CSV-style: a field starting with a quote runs to its closing quote (`""` is a quote).
/// `anywhere`: a quote inside a field opens one too, as when the text is read from its end.
pub fn split_quoted(text: &str, delims: &[Rc<str>], anywhere: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut rest = text;
    let mut field_start = true;
    let mut quoted = false;
    while !rest.is_empty() {
        if quoted {
            if let Some(r) = rest.strip_prefix("\"\"") {
                cur.push('"');
                rest = r;
            } else if let Some(r) = rest.strip_prefix('"') {
                quoted = false;
                rest = r;
            } else {
                let mut cs = rest.chars();
                if let Some(c) = cs.next() {
                    cur.push(c);
                }
                rest = cs.as_str();
            }
            continue;
        }
        if (field_start || anywhere)
            && let Some(r) = rest.strip_prefix('"')
        {
            quoted = true;
            field_start = false;
            rest = r;
            continue;
        }
        if let Some(r) = after_any(rest, delims) {
            out.push(std::mem::take(&mut cur));
            field_start = true;
            rest = r;
            continue;
        }
        let mut cs = rest.chars();
        if let Some(c) = cs.next() {
            cur.push(c);
        }
        rest = cs.as_str();
        field_start = false;
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_splitting() {
        assert_eq!(split_quoted("a,\"b,c\",\"d\"\"e\"", &[",".into()], false), vec!["a", "b,c", "d\"e"]);
    }
}
