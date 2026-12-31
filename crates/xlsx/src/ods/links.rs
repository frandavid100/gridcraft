//! References to other documents. The model writes them as Excel files do, `[1]Sheet1!A1`, where 1
//! is a link the workbook holds: an `externalLink` part with the document's address, the sheets
//! used and the values they had, which OpenDocument keeps in hidden tables named after both
//! (`'file:///C:/prices.ods'#Sheet1`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use gridcraft_core::Value;
use gridcraft_model::{Preserved, PreservedPart, PreservedRel, PreservedXml, Workbook};

use super::content::Table;
use crate::xml::{esc, esc_attr};

const NS_MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const NS_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml";
/// Most saved cells written for one sheet of another document.
const MAX_CELLS: usize = 200_000;

/// The document and sheet a hidden table holds a copy of.
pub(super) fn source_of(table: &Table) -> Option<(&str, &str)> {
    table.parts.iter().find(|p| p.name == "table:table-source")?;
    let (document, sheet) = table.name.strip_prefix('\'')?.split_once("'#")?;
    Some((document, sheet.trim_start_matches('$').trim_matches('\'')))
}

/// Adds the links to `documents`, numbered from 1 as the formulas refer to them. `sheets` are the
/// sheets referred to, by document number, and `copies` the hidden tables.
pub(super) fn add(wb: &mut Workbook, documents: &[String], sheets: &[(usize, String)], copies: &[Table]) {
    if documents.is_empty() {
        return;
    }
    let saved: HashMap<(&str, &str), &Table> = copies.iter().filter_map(|t| source_of(t).map(|s| (s, t))).collect();
    let mut p = Preserved::default();
    let mut list = format!("<externalReferences xmlns:r=\"{NS_REL}\">");
    for (i, document) in documents.iter().enumerate() {
        let n = i + 1;
        let used: Vec<&str> = sheets.iter().filter(|(d, _)| *d == n).map(|(_, s)| s.as_str()).collect();
        let mut xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<externalLink xmlns=\"{NS_MAIN}\"><externalBook xmlns:r=\"{NS_REL}\" r:id=\"rId1\"><sheetNames>"
        );
        for s in &used {
            let _ = write!(xml, "<sheetName val=\"{}\"/>", esc_attr(s));
        }
        xml.push_str("</sheetNames><sheetDataSet>");
        for (i, s) in used.iter().enumerate() {
            match saved.get(&(document.as_str(), *s)) {
                Some(t) => {
                    let _ = write!(xml, "<sheetData sheetId=\"{i}\">");
                    saved_cells(&mut xml, t);
                    xml.push_str("</sheetData>");
                }
                None => {
                    let _ = write!(xml, "<sheetData sheetId=\"{i}\" refreshError=\"1\"/>");
                }
            }
        }
        xml.push_str("</sheetDataSet></externalBook></externalLink>");
        let name = format!("xl/externalLinks/externalLink{n}.xml");
        let id = format!("rIdLink{n}");
        let _ = write!(list, "<externalReference r:id=\"{id}\"/>");
        p.rels.push(PreservedRel { id, rel_type: format!("{NS_REL}/externalLink"), target: name.clone(), external: false });
        p.parts.push(PreservedPart {
            name,
            content_type: CONTENT_TYPE.into(),
            data: xml.into_bytes().into(),
            rels: vec![PreservedRel { id: "rId1".into(), rel_type: format!("{NS_REL}/externalLinkPath"), target: document.clone(), external: true }],
            ..PreservedPart::default()
        });
    }
    list.push_str("</externalReferences>");
    p.elements.push(PreservedXml { slot: "externalReferences".into(), xml: list });
    wb.external = crate::external::books(&p);
    wb.preserved = Some(Arc::new(p));
}

/// The rows of a hidden table, as an external link holds them.
fn saved_cells(xml: &mut String, t: &Table) {
    let mut open = None;
    for (at, c) in t.sheet.cells.iter().take(MAX_CELLS) {
        let (kind, text) = match &c.value {
            Value::Number(n) => ("", n.to_string()),
            Value::Text(s) => (" t=\"str\"", esc(s).to_string()),
            Value::Bool(b) => (" t=\"b\"", u8::from(*b).to_string()),
            Value::Error(e) => (" t=\"e\"", e.as_str().to_string()),
            _ => continue,
        };
        if open != Some(at.row) {
            if open.is_some() {
                xml.push_str("</row>");
            }
            let _ = write!(xml, "<row r=\"{}\">", at.row + 1);
            open = Some(at.row);
        }
        let _ = write!(xml, "<cell r=\"{}\"{kind}><v>{text}</v></cell>", at.a1());
    }
    if open.is_some() {
        xml.push_str("</row>");
    }
}
