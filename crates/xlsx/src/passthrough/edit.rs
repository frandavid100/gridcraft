//! Small changes to the XML of kept parts, everything else left as it was.

use super::*;

/// An element's attributes as [`edit`] shows them: names as written, values escaped as in the file.
pub(crate) type Attrs = Vec<(String, String)>;

/// Passes the local name and attributes of every element of `data` to `f`, which can change the
/// attributes, or return `false` to leave the element out with all it holds. `None` when the XML
/// is damaged.
pub(crate) fn edit(data: &[u8], f: &mut dyn FnMut(&str, &mut Attrs) -> bool) -> Option<Vec<u8>> {
    let text = xml::to_utf8(data);
    let mut reader = Reader::from_reader(text.as_ref());
    let mut writer = Writer::new(Vec::with_capacity(data.len()));
    let mut buf = vec![];
    let mut skipped = 0usize;
    loop {
        let event = reader.read_event_into(&mut buf).ok()?;
        match event {
            Event::Eof => break,
            Event::Start(_) if skipped > 0 => skipped += 1,
            Event::End(_) if skipped > 0 => skipped -= 1,
            _ if skipped > 0 => {}
            Event::Start(e) => match edited(&e, f)? {
                Some(e) => writer.write_event(Event::Start(e)).ok()?,
                None => skipped = 1,
            },
            Event::Empty(e) => {
                if let Some(e) = edited(&e, f)? {
                    writer.write_event(Event::Empty(e)).ok()?;
                }
            }
            event => writer.write_event(event).ok()?,
        }
        buf.clear();
    }
    (skipped == 0).then(|| writer.into_inner())
}

fn edited(e: &BytesStart<'_>, f: &mut dyn FnMut(&str, &mut Attrs) -> bool) -> Option<Option<BytesStart<'static>>> {
    let mut attrs: Attrs = vec![];
    for a in e.attributes().with_checks(false) {
        let a = a.ok()?;
        attrs.push((a.key.as_ref().to_string(), a.value.to_string()));
    }
    if !f(e.local_name().as_ref(), &mut attrs) {
        return Some(None);
    }
    let mut out = BytesStart::new(e.name().as_ref().to_owned());
    for (k, v) in &attrs {
        out.push_attribute(Attribute { key: QName(k), value: Cow::Borrowed(v) });
    }
    Some(Some(out))
}

/// Sets the attribute `name` to the plain text `value`.
pub(crate) fn set(attrs: &mut Attrs, name: &str, value: &str) {
    let value = esc_attr(value).to_string();
    match attrs.iter_mut().find(|(k, _)| k == name) {
        Some(a) => a.1 = value,
        None => attrs.push((name.to_string(), value)),
    }
}
