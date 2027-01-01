//! Original ODS packages assembled in Rust, not files from another spreadsheet application.

use gridcraft_core::{CellError, CellRef, RangeRef, Value};
use gridcraft_model::Color;

use super::make_zip;
use crate::{Format, IoError, read_ods, read_xlsx, sniff, write_xlsx};

const MIME: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet";
const MANIFEST: &[u8] = br#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/></manifest:manifest>"#;

fn content(tables: &str) -> String {
    format!(
        r#"<?xml version="1.0"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
    )
}
pub(crate) fn ods(tables: &str) -> Vec<u8> {
    make_zip(&[("mimetype", MIME), ("META-INF/manifest.xml", MANIFEST), ("content.xml", content(tables).as_bytes())])
}
fn row(cells: &str) -> Vec<u8> {
    ods(&format!(r#"<table:table table:name="Data"><table:table-row>{cells}</table:table-row></table:table>"#))
}
fn text(s: &str) -> Value {
    Value::Text(s.into())
}

/// A start tag with thousands of `xmlns:` declarations is refused instead of allocated
/// (RUSTSEC-2026-0195: the resolver kept a binding per declaration, with no cap).
#[test]
fn ods_namespace_declaration_bomb_is_rejected() {
    let bomb = |n: usize| -> String { (0..n).map(|i| format!(" xmlns:p{i}=\"urn:p{i}\"")).collect() };
    let doc = |decls: &str| {
        format!(
            r#"<?xml version="1.0"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"{decls}><office:body><office:spreadsheet><table:table table:name="Data"><table:table-row><table:table-cell office:value-type="float" office:value="1"><text:p>1</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#
        )
    };
    let build = |decls: &str| make_zip(&[("mimetype", MIME), ("META-INF/manifest.xml", MANIFEST), ("content.xml", doc(decls).as_bytes())]);
    let ok = read_ods(&build(&bomb(8)));
    assert!(ok.is_ok(), "a handful of namespaces still reads: {:?}", ok.err());
    assert!(read_ods(&build(&bomb(10_000))).is_err(), "a tag with thousands of declarations is refused");
}

#[test]
fn ods_typed_values_and_formulas_are_read_and_survive_xlsx() {
    let bytes = row(r#"
        <table:table-cell office:value-type="float" office:value="42.5"/>
        <table:table-cell office:value-type="boolean" office:boolean-value="true"/>
        <table:table-cell office:value-type="percentage" office:value="0.25"/>
        <table:table-cell office:value-type="currency" office:currency="USD" office:value="19.99"/>
        <table:table-cell office:value-type="string" office:string-value="literal =1+1"/>
        <table:table-cell table:formula="of:=[.A1]*2" office:value-type="float" office:value="85"><text:p>85</text:p></table:table-cell>
        <table:table-cell table:formula="of:=1/0" office:value-type="string"><text:p>#DIV/0!</text:p></table:table-cell>
        <table:table-cell table:formula="of:=UNKNOWN()"/>
        <table:table-cell table:formula="of:=1$2"/>
        <table:table-cell office:value-type="float" office:value="NaN"><text:p>unavailable</text:p></table:table-cell>
        <table:table-cell office:value-type="boolean" office:boolean-value="0"/>
        <table:table-cell office:value-type="string"><text:p>#N/A</text:p></table:table-cell>
    "#);
    let (wb, report) = read_ods(&bytes).unwrap();
    assert!(report.warnings.iter().any(|w| w.contains("unsupported or missing")));
    assert!(report.warnings.iter().any(|w| w.starts_with("1 formulas use syntax")), "{:?}", report.warnings);
    let expected = [
        (Value::Number(42.5), None),
        (Value::Bool(true), None),
        (Value::Number(0.25), None),
        (Value::Number(19.99), None),
        (text("literal =1+1"), None),
        (Value::Number(85.0), Some("A1*2")),
        (Value::Error(CellError::Div0), Some("1/0")),
        (Value::Empty, Some("UNKNOWN()")),
        (text("[Unavailable ODS formula result]"), None),
        (text("unavailable"), None),
        (Value::Bool(false), None),
        (text("#N/A"), None),
    ];
    let (reopened, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    for wb in [wb, reopened] {
        for (c, (value, formula)) in expected.iter().enumerate() {
            let cell = wb.sheets[0].cell(CellRef::new(0, c as u32)).unwrap();
            assert_eq!((&cell.value, cell.formula.as_ref().map(|f| f.text.as_str())), (value, *formula), "column {c}");
        }
    }
}

/// Array formulas keep their range, a range used as one value is intersected as ODF does, and
/// formulas follow the names the sheets get.
#[test]
fn ods_array_formulas_and_formulas_across_sheets() {
    let bytes = ods(r#"
      <table:table table:name="Uno"><table:table-row>
        <table:table-cell table:number-matrix-rows-spanned="1" table:number-matrix-columns-spanned="2" table:formula="of:=TRANSPOSE(['a/b'.A1:.A2])" office:value-type="float" office:value="1"/>
        <table:table-cell office:value-type="float" office:value="2"/>
        <table:table-cell table:formula="of:=['a/b'.A1:.A9]*2" office:value-type="float" office:value="2"/>
        <table:table-cell table:formula="of:=SUM(tasas)" office:value-type="float" office:value="3"/>
      </table:table-row></table:table>
      <table:table table:name="a/b"><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row>
      <table:table-row><table:table-cell office:value-type="float" office:value="2"/></table:table-row></table:table>
      <table:database-ranges><table:database-range table:name="tasas" table:target-range-address="'a/b'.A1:'a/b'.A2"/><table:database-range table:name="otra" table:target-range-address="Uno.A1:Uno.A2"/></table:database-ranges>
    "#);
    let (wb, _) = read_ods(&bytes).unwrap();
    let f = |c| wb.sheets[0].cell(CellRef::new(0, c)).unwrap().formula.clone().unwrap();
    assert_eq!((f(0).text.as_str(), f(0).array), ("TRANSPOSE(ab!A1:A2)", RangeRef::parse("A1:B1")));
    assert_eq!((f(2).text.as_str(), f(2).array), ("@ab!A1:A9*2", None));
    let names: Vec<_> = wb.names.iter().map(|n| (n.name.as_str(), n.formula.as_str())).collect();
    assert_eq!(names, [("tasas", "ab!$A$1:$A$2")]);
}

#[test]
fn ods_defined_names_keep_their_scope_and_their_relative_references() {
    let bytes = ods(r#"
      <table:table table:name="Uno"><table:named-expressions><table:named-range table:name="local" table:base-cell-address="$Uno.$A$1" table:cell-range-address="$Uno.$B$2"/></table:named-expressions></table:table>
      <table:table table:name="Dos"/>
      <table:named-expressions>
        <table:named-range table:name="datos" table:base-cell-address="$Uno.$C$3" table:cell-range-address="$Uno.$A$1:.$B$9"/>
        <table:named-range table:name="varios" table:base-cell-address="$Uno.$A$1" table:cell-range-address="$Uno.$A$1 $Dos.$B$2"/>
        <table:named-expression table:name="anterior" table:base-cell-address="$Uno.$C$3" table:expression="of:=[$Uno.B3]*(1+[$Uno.$D$1])"/>
        <table:named-expression table:name="arriba" table:base-cell-address="$Uno.$A$2" table:expression="[$Uno.A1]"/>
        <table:named-expression table:name="mala" table:base-cell-address="$Uno.$A$2" table:expression="of:=1$2"/>
      </table:named-expressions>
    "#);
    let (wb, report) = read_ods(&bytes).unwrap();
    let names: Vec<_> = wb.names.iter().map(|n| (n.name.as_str(), n.scope, n.formula.as_str())).collect();
    assert_eq!(
        names,
        [
            ("datos", None, "Uno!$A$1:$B$9"),
            ("varios", None, "(Uno!$A$1,Dos!$B$2)"),
            ("anterior", None, "Uno!XFD1*(1+Uno!$D$1)"),
            ("arriba", None, "Uno!A1048576"),
            ("local", Some(0), "Uno!$B$2"),
        ]
    );
    assert!(report.warnings.iter().any(|w| w.starts_with("1 defined names")));
}

/// The hidden table with another document's values is no sheet: it is what the link remembers.
#[test]
fn ods_references_to_other_documents_become_links() {
    let bytes = ods(r#"
      <table:table table:name="Uno"><table:table-row><table:table-cell table:formula="of:=['file:///C:/b.xlsx'#$Hoja1.B1]+1" office:value-type="float" office:value="8"/></table:table-row></table:table>
      <table:table table:name="'file:///C:/b.xlsx'#Hoja1"><table:table-source table:table-name="Hoja1"/><table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="7"/></table:table-row></table:table>
    "#);
    let (wb, report) = read_ods(&bytes).unwrap();
    assert_eq!(wb.sheets.len(), 1);
    assert_eq!(wb.sheets[0].cell(CellRef::new(0, 0)).unwrap().formula.as_ref().unwrap().text, "[1]Hoja1!B1+1");
    assert!(report.warnings.iter().any(|w| w.contains("links to other documents")));
    let saved = write_xlsx(&wb).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&saved)).unwrap();
    let mut part = |name: &str| std::io::read_to_string(zip.by_name(name).unwrap()).unwrap();
    assert!(part("xl/workbook.xml").contains("<externalReference "));
    let names: Vec<String> = zip::ZipArchive::new(std::io::Cursor::new(&saved)).unwrap().file_names().map(|n| n.unwrap().into_owned()).collect();
    let link = names.iter().find(|n| n.starts_with("xl/externalLinks/") && !n.contains("_rels")).unwrap();
    let xml = part(link);
    assert!(xml.contains(r#"<sheetName val="Hoja1"/>"#) && xml.contains(r#"<cell r="B1"><v>7</v></cell>"#), "{xml}");
    let (reopened, _) = read_xlsx(&saved).unwrap();
    assert_eq!(reopened.sheets[0].cell(CellRef::new(0, 0)).unwrap().formula.as_ref().unwrap().text, "[1]Hoja1!B1+1");
}

#[test]
fn ods_ordered_text_preserves_paragraphs_runs_entities_spaces_tabs_and_breaks() {
    let bytes = row(
        r#"<table:table-cell office:value-type="string"><text:p>one <text:span>two &amp; three</text:span> four<text:s text:c="3"/><text:a>five</text:a><text:tab/>six<text:line-break/>seven&#33;<![CDATA[<eight>]]></text:p><text:p>nine</text:p><office:annotation><text:p>not cell text</text:p></office:annotation></table:table-cell>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    assert_eq!(wb.sheets[0].value(CellRef::new(0, 0)), text("one two & three four   five\tsix\nseven!<eight>\nnine"));
    let bytes = row(r#"<table:table-cell office:value-type="string"><text:p>
          one
        <text:span>two</text:span>
          three four<text:s text:c="2"/>
        </text:p><text:p><text:s/>five</text:p></table:table-cell>"#);
    assert_eq!(read_ods(&bytes).unwrap().0.sheets[0].value(CellRef::new(0, 0)), text("one two three four  \n five"));
    // A space LibreOffice wrote at the end is part of the text.
    let bytes = row(
        r#"<table:table-cell office:value-type="string"><text:p>uno <text:span>dos </text:span></text:p><text:p>tres </text:p></table:table-cell>"#,
    );
    assert_eq!(read_ods(&bytes).unwrap().0.sheets[0].value(CellRef::new(0, 0)), text("uno dos \ntres "));
}

#[test]
fn ods_calculation_settings_and_the_days_before_1900() {
    let bytes = ods(
        r#"<table:calculation-settings table:precision-as-shown="true"><table:null-date table:date-value="1904-01-01"/><table:iteration table:status="enable" table:steps="7" table:maximum-difference="0.5"/></table:calculation-settings>
      <table:table table:name="Data"><table:table-row><table:table-cell office:value-type="date" office:date-value="1904-01-02"/></table:table-row></table:table>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    assert_eq!(wb.date_system, gridcraft_core::DateSystem::D1904);
    assert_eq!(wb.sheets[0].value(CellRef::new(0, 0)), Value::Number(1.0));
    assert!(wb.calc.precision_as_displayed && wb.calc.iterative && wb.calc.max_iterations == 7 && wb.calc.max_change == 0.5);
    let bytes = row(
        r#"<table:table-cell office:value-type="date" office:date-value="1899-12-30"/><table:table-cell office:value-type="date" office:date-value="1899-12-30T12:00:00"/><table:table-cell office:value-type="date" office:date-value="1899-12-31"/>"#,
    );
    let sh = read_ods(&bytes).unwrap().0.sheets[0].clone();
    assert_eq!([0, 1, 2].map(|c| sh.value(CellRef::new(0, c))), [0.0, 0.5, 1.0].map(Value::Number));
}

#[test]
fn ods_repeats_merges_sheet_names_and_empty_tail_remain_sparse() {
    let bytes = ods(r#"
      <table:table table:name="First &amp; Second">
        <table:table-header-rows><table:table-row><table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="2" office:value-type="string"><text:p>merged</text:p></table:table-cell><table:covered-table-cell office:value-type="float" office:value="99"/></table:table-row></table:table-header-rows>
        <table:table-row><table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>
        <table:table-row-group><table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-repeated="3" office:value-type="float" office:value="7"/></table:table-row></table:table-row-group>
        <table:table-row table:number-rows-repeated="1048572"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>
      </table:table>
      <table:table table:name="Another"><table:table-row><table:table-cell office:value-type="string" office:string-value="second sheet"/></table:table-row></table:table>
    "#);
    let (wb, _) = read_ods(&bytes).unwrap();
    assert_eq!(wb.sheets.len(), 2);
    assert_eq!(wb.sheets[0].name, "First & Second");
    assert_eq!(wb.sheets[0].cells.len(), 8);
    assert_eq!(wb.sheets[0].value(CellRef::new(0, 1)), Value::Number(99.0));
    assert_eq!(wb.sheets[0].merges, vec![RangeRef::new(CellRef::new(0, 0), CellRef::new(1, 1))]);
    assert_eq!(wb.sheets[0].value(CellRef::new(3, 2)), Value::Number(7.0));
    assert_eq!(wb.sheets[1].value(CellRef::new(0, 0)), text("second sheet"));
}

#[test]
fn ods_tables_are_the_only_sheets_with_unique_valid_names() {
    let cell = r#"<table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row>"#;
    let bytes = ods(&format!(
        r#"<table:table table:name="Data">{cell}</table:table><table:table table:name="data">{cell}</table:table><table:table table:name="a/b">{cell}</table:table>"#
    ));
    let (wb, report) = read_ods(&bytes).unwrap();
    let names: Vec<&str> = wb.sheets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Data", "data (2)", "ab"]);
    assert!(wb.sheets.iter().all(|s| s.value(CellRef::new(0, 0)) == Value::Number(1.0)));
    assert!(report.warnings.iter().any(|w| w.contains("renamed")));
}

#[test]
fn ods_dates_and_durations_use_formats_and_unsupported_values_stay_text() {
    let bytes = row(r#"
        <table:table-cell office:value-type="date" office:date-value="1900-02-28"/>
        <table:table-cell office:value-type="date" office:date-value="2026-10-07T18:30:00.125"/>
        <table:table-cell office:value-type="time" office:time-value="P1DT2H3M4.5S"/>
        <table:table-cell office:value-type="time" office:time-value="-PT2H"/>
        <table:table-cell office:value-type="date" office:date-value="1900-02-29"/>
        <table:table-cell office:value-type="date" office:date-value="2026-10-07T18:00:00Z"/>
        <table:table-cell office:value-type="time" office:time-value="P1M"/>
        <table:table-cell office:value-type="time" office:time-value="PT2M1H"/>
    "#);
    let (wb, report) = read_ods(&bytes).unwrap();
    let s = &wb.sheets[0];
    assert_eq!(s.value(CellRef::new(0, 0)), Value::Number(59.0));
    assert_eq!(s.value(CellRef::new(0, 1)), Value::Number(46302.0 + 66600.125 / 86400.0));
    assert_eq!(s.value(CellRef::new(0, 2)), Value::Number(1.0 + 7384.5 / 86400.0));
    assert_eq!(s.value(CellRef::new(0, 3)), Value::Number(-2.0 / 24.0));
    for (c, value) in [(4, "1900-02-29"), (5, "2026-10-07T18:00:00Z"), (6, "P1M"), (7, "PT2M1H")] {
        assert_eq!(s.value(CellRef::new(0, c)), text(value));
    }
    assert_eq!(wb.styles.get(s.cell(CellRef::new(0, 0)).unwrap().style).num_fmt.as_str(), "yyyy-mm-dd");
    assert_eq!(wb.styles.get(s.cell(CellRef::new(0, 2)).unwrap().style).num_fmt.as_str(), "[h]:mm:ss.000");
    assert_eq!(report.warnings.len(), 2);
}

#[test]
fn ods_namespaces_are_resolved_not_inferred_from_prefix_or_local_name() {
    let xml = content(r#"<table:table table:name="Actual"><table:table-row><table:table-cell office:value-type="float" office:value="9"/></table:table-row></table:table>"#)
        .replace("<office:", "<o:").replace("</office:", "</o:").replace(" office:", " o:").replace("xmlns:office=", "xmlns:o=")
        .replace("<table:", "<t:").replace("</table:", "</t:").replace(" table:", " t:").replace("xmlns:table=", "xmlns:t=");
    let bytes = make_zip(&[("mimetype", MIME), ("content.xml", xml.as_bytes())]);
    assert_eq!(read_ods(&bytes).unwrap().0.sheets[0].value(CellRef::new(0, 0)), Value::Number(9.0));
    let spoofed = xml.replace("urn:oasis:names:tc:opendocument:xmlns:table:1.0", "wrong-namespace");
    assert!(read_ods(&make_zip(&[("mimetype", MIME), ("content.xml", spoofed.as_bytes())])).is_err());
    let bytes =
        row(r#"<table:table-cell xmlns:fake="wrong-namespace" fake:value-type="float" fake:value="123"><text:p>kept</text:p></table:table-cell>"#);
    assert_eq!(read_ods(&bytes).unwrap().0.sheets[0].value(CellRef::new(0, 0)), text("kept"));
}

#[test]
fn ods_rejects_bad_packages_encryption_and_truncated_xml() {
    assert!(read_ods(b"not zip").is_err());
    let xml = content(r#"<table:table table:name="Data"/>"#);
    for mime in [b"application/zip".as_slice(), b"application/vnd.oasis.opendocument.spreadsheet "] {
        assert!(read_ods(&make_zip(&[("mimetype", mime), ("content.xml", xml.as_bytes())])).is_err());
    }
    // As LibreOffice writes it: the encryption data belongs to the encrypted file's entry.
    let encrypted = br#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"><manifest:encryption-data manifest:checksum-type="SHA1/1K" manifest:checksum="AAAA"/></manifest:file-entry></manifest:manifest>"#;
    assert!(
        read_ods(&make_zip(&[("mimetype", MIME), ("META-INF/manifest.xml", encrypted), ("content.xml", xml.as_bytes())]))
            .unwrap_err()
            .to_string()
            .contains("encrypted")
    );
    for bad in [
        xml.trim_end_matches("</office:document-content>").to_owned(),
        xml.replace("</office:spreadsheet>", "</office:wrong>"),
        "<root/>".to_owned(),
        format!("{xml}{xml}"),
    ] {
        assert!(read_ods(&make_zip(&[("mimetype", MIME), ("content.xml", bad.as_bytes())])).is_err(), "{bad}");
    }
    let deep = content(&format!("{}{}", "<x>".repeat(300), "</x>".repeat(300)));
    assert!(read_ods(&make_zip(&[("mimetype", MIME), ("content.xml", deep.as_bytes())])).is_err());
}

#[test]
fn ods_expansion_bounds_stop_small_repeat_bombs() {
    for cells in [
        r#"<table:table-cell table:number-columns-repeated="4294967296"/>"#,
        r#"<table:table-cell table:number-columns-repeated="4294967295" office:value-type="float" office:value="1"/>"#,
        r#"<table:table-cell table:number-columns-repeated="0"/>"#,
        r#"<table:table-cell table:number-columns-repeated="16384"/><table:table-cell office:value-type="float" office:value="1"/>"#,
        r#"<table:table-cell table:number-columns-repeated="16384"/><table:table-cell table:number-columns-spanned="2"/>"#,
        r#"<table:table-cell table:number-columns-repeated="16384" table:number-columns-spanned="2" office:value-type="float" office:value="1"/>"#,
        r#"<table:table-cell office:value-type="string"><text:p><text:s text:c="4294967295"/></text:p></table:table-cell>"#,
    ] {
        assert!(read_ods(&row(cells)).is_err(), "{cells}");
    }
    let cells = ods(
        r#"<table:table table:name="Data"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="8" office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
    );
    assert!(matches!(read_ods(&cells), Err(IoError::TooLarge(_))));
    let text = format!(
        r#"<table:table table:name="Data"><table:table-row table:number-rows-repeated="100000"><table:table-cell office:value-type="string" office:string-value="{}"/></table:table-row></table:table>"#,
        "x".repeat(1024)
    );
    assert!(matches!(read_ods(&ods(&text)), Err(IoError::TooLarge(_))));
    // A row repeated once more than its cells' text allows is refused too, and one that fits reads.
    let cell = format!(r#"<table:table-cell office:value-type="string" office:string-value="{}"/>"#, "y".repeat(1024));
    let rows = |n: u32| {
        ods(&format!(r#"<table:table table:name="Data"><table:table-row table:number-rows-repeated="{n}">{cell}</table:table-row></table:table>"#))
    };
    assert!(read_ods(&rows(65_537)).is_ok());
    assert!(matches!(read_ods(&rows(65_538)), Err(IoError::TooLarge(_))));
}

#[test]
fn ods_sniff_requires_exact_bounded_mimetype() {
    assert_eq!(sniff(&row("")), Format::Ods);
    assert_eq!(sniff(&make_zip(&[("mimetype", b"application/zip")])), Format::Xlsx);
    assert_eq!(sniff(&make_zip(&[("elsewhere", MIME)])), Format::Xlsx);
    assert_eq!(sniff(&make_zip(&[("mimetype", &vec![b'x'; 1_000_000])])), Format::Xlsx);
    assert_eq!(sniff(b"a,b\n1,2"), Format::Csv);
}

#[test]
fn ods_invalid_sheet_names_are_made_safe_for_xlsx() {
    let long = "A".repeat(50);
    let bytes = ods(&format!(
        r#"<table:table table:name="{long}"/><table:table table:name="{long}"/><table:table table:name="'History'"/><table:table table:name="[]:*?"/>"#
    ));
    let (wb, report) = read_ods(&bytes).unwrap();
    for (i, sheet) in wb.sheets.iter().enumerate() {
        assert!(wb.check_sheet_name(&sheet.name, Some(i)).is_ok());
    }
    assert!(report.warnings.iter().any(|w| w.contains("sheet names")));
    assert_eq!(read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0.sheets.len(), 4);
}

#[test]
fn ods_extension_error_cache_never_imports_its_placeholder_zero() {
    let bytes = row(
        r#"<table:table-cell xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" calcext:value-type="error" office:value-type="float" office:value="0" table:formula="of:=1/0"><text:p>#DIV/0!</text:p></table:table-cell>"#,
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    assert_eq!(wb.sheets[0].value(CellRef::new(0, 0)), Value::Error(CellError::Div0));
    assert!(!report.warnings.iter().any(|w| w.contains("unsupported or missing")));
}

#[test]
fn ods_blank_repeats_past_the_sheet_edge_are_clipped() {
    // Writers with larger sheets pad to their own edge; blank padding past ours carries no data.
    let bytes = ods(r#"<table:table table:name="Data">
        <table:table-row><table:table-cell office:value-type="float" office:value="1"/><table:table-cell table:number-columns-repeated="4294967295"/><table:table-cell/></table:table-row>
        <table:table-row table:number-rows-repeated="16777215"><table:table-cell table:number-columns-repeated="16777216"/></table:table-row>
        <table:table-row table:number-rows-repeated="5"><table:table-cell/></table:table-row>
      </table:table>"#);
    let (wb, _) = read_ods(&bytes).unwrap();
    assert_eq!(wb.sheets[0].cells.len(), 1);
    assert_eq!(wb.sheets[0].value(CellRef::new(0, 0)), Value::Number(1.0));
    // Data after the clipped edge is still an error, never silently dropped.
    let late = ods(
        r#"<table:table table:name="Data"><table:table-row table:number-rows-repeated="1048576"><table:table-cell/></table:table-row><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table>"#,
    );
    assert!(matches!(read_ods(&late), Err(IoError::TooLarge(_))));
}

#[test]
fn an_ods_formula_with_an_empty_text_result_is_not_marked_unavailable() {
    // As LibreOffice 24 writes them.
    let bytes = row(r#"
        <table:table-cell table:formula="of:=IF([.A2]=&quot;&quot;;&quot;&quot;;1)"><text:p/></table:table-cell>
        <table:table-cell table:formula="of:=T([.A2])" office:value-type="string" office:string-value=""><text:p/></table:table-cell>
    "#);
    let (wb, report) = read_ods(&bytes).unwrap();
    let sh = wb.sheet(0).unwrap();
    assert_eq!((sh.value(CellRef::new(0, 0)), sh.value(CellRef::new(0, 1))), (text(""), text("")));
    assert!(!report.warnings.iter().any(|w| w.contains("unsupported or missing")));
}

/// A document with `styles` in styles.xml, and `automatic` styles before the tables.
fn styled_package(styles: &str, automatic: &str, tables: &str) -> Vec<u8> {
    full_package(styles, automatic, tables, "")
}

fn full_package(styles: &str, automatic: &str, tables: &str, settings: &str) -> Vec<u8> {
    package_with(styles, automatic, tables, settings, &[])
}

/// A package with more parts, whose `XMLNS` stands for the namespaces.
fn package_with(styles: &str, automatic: &str, tables: &str, settings: &str, more: &[(&str, &str)]) -> Vec<u8> {
    let xmlns = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" xmlns:form="urn:oasis:names:tc:opendocument:xmlns:form:1.0" xmlns:chart="urn:oasis:names:tc:opendocument:xmlns:chart:1.0""#;
    let content = format!(
        "<office:document-content {xmlns}><office:automatic-styles>{automatic}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
    );
    let styles = format!("<office:document-styles {xmlns}>{styles}</office:document-styles>");
    let settings = format!("<office:document-settings {xmlns}><office:settings>{settings}</office:settings></office:document-settings>");
    let more: Vec<(&str, String)> = more.iter().map(|(n, x)| (*n, x.replace("XMLNS", xmlns))).collect();
    let mut parts = vec![
        ("mimetype", MIME),
        ("META-INF/manifest.xml", MANIFEST),
        ("content.xml", content.as_bytes()),
        ("styles.xml", styles.as_bytes()),
        ("settings.xml", settings.as_bytes()),
    ];
    parts.extend(more.iter().map(|(n, x)| (*n, x.as_bytes())));
    make_zip(&parts)
}

const STYLES: &str = r##"<office:font-face-decls><style:font-face style:name="Arial1" svg:font-family="Arial" style:font-family-generic="swiss"/></office:font-face-decls>
<office:styles>
  <style:default-style style:family="table-cell"><style:text-properties style:font-name="Arial1"/></style:default-style>
  <number:number-style style:name="N4"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:number-style>
  <style:style style:name="Default" style:family="table-cell"><style:text-properties fo:font-family="Calibri" fo:font-size="11pt" fo:color="#112233"/></style:style>
  <style:style style:name="Good_20_one" style:display-name="Good one" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N4"><style:table-cell-properties fo:background-color="#c6efce"/></style:style>
</office:styles>"##;

#[test]
fn cell_styles_with_their_parents() {
    use gridcraft_model::{BorderStyle, HAlign, Underline, VAlign, VertAlign};
    let automatic = r##"
      <number:date-style style:name="N36" number:automatic-order="true"><number:day number:style="long"/><number:text>/</number:text><number:month number:style="long"/><number:text>/</number:text><number:year number:style="long"/></number:date-style>
      <style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Good_20_one">
        <style:table-cell-properties fo:border="0.74pt solid #000000" fo:border-left="1.76pt solid #ff0000" style:diagonal-tl-br="0.06pt solid #000000" fo:wrap-option="wrap" style:vertical-align="middle" style:cell-protect="none" style:rotation-angle="270" style:text-align-source="fix"/>
        <style:paragraph-properties fo:text-align="end" fo:margin-left="0.931cm"/>
        <style:text-properties style:font-name="Arial1" fo:font-weight="bold" fo:font-style="italic" style:text-underline-style="solid" style:text-underline-type="double" style:text-line-through-style="solid" style:use-window-font-color="true" style:text-position="super 58%"/>
      </style:style>
      <style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="N36"><style:table-cell-properties style:text-align-source="value-type"/><style:paragraph-properties fo:text-align="center"/></style:style>"##;
    let bytes = styled_package(
        STYLES,
        automatic,
        r#"<table:table table:name="A"><table:table-row>
          <table:table-cell table:style-name="ce1" office:value-type="float" office:value="1234.5"/>
          <table:table-cell table:style-name="ce2" office:value-type="date" office:date-value="2026-12-29"/>
          <table:table-cell office:value-type="percentage" office:value="0.5"/>
        </table:table-row></table:table>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    let style = |c| wb.styles.get(wb.sheets[0].style_id(CellRef::new(0, c)));
    let s = style(0);
    assert_eq!(
        (s.font.name.as_str(), s.font.size, s.font.bold, s.font.italic),
        ("Arial", 11.0, true, true),
        "the nearest way of naming a font counts"
    );
    assert_eq!((s.font.underline, s.font.strike, s.font.color, s.font.vert), (Underline::Double, true, Color::Auto, VertAlign::Superscript));
    assert_eq!(s.num_fmt.as_str(), "#,##0.00", "the parent's");
    assert_eq!((s.fill.fg, s.fill.pattern), (Color::Rgb(0xc6efce), gridcraft_model::PatternType::Solid));
    let b = &s.borders;
    assert_eq!([b.left, b.right, b.top, b.bottom, b.diag_down, b.diag_up].map(|l| l.style), {
        use BorderStyle::*;
        [Medium, Thin, Thin, Thin, Hair, None]
    });
    assert_eq!((b.left.color, b.right.color), (Color::Rgb(0xff0000), Color::Auto));
    assert_eq!((s.align.h, s.align.v, s.align.wrap, s.align.rotation, s.align.indent), (HAlign::Right, VAlign::Center, true, -90, 2));
    assert!(!s.protection.locked);
    assert_eq!((style(1).num_fmt.as_str(), style(1).align.h), ("m/d/yyyy", HAlign::General), "a short date follows the reader's region");
    assert_eq!((style(2).num_fmt.as_str(), style(2).font.name.as_str(), style(2).font.color), ("0.00%", "Calibri", Color::Rgb(0x112233)));
    // The common style is one of the workbook's.
    assert_eq!(wb.cell_styles.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Good one"]);
}

#[test]
fn the_short_date_of_a_language_has_two_digits_in_each_place() {
    let automatic = r#"<number:date-style style:name="N30" number:language="es" number:automatic-order="true" number:format-source="language"><number:day/><number:text>/</number:text><number:month/><number:text>/</number:text><number:year/></number:date-style>
      <style:style style:name="ce1" style:family="table-cell" style:data-style-name="N30"/>"#;
    let cell = r#"<table:table table:name="A"><table:table-row><table:table-cell table:style-name="ce1" office:value-type="date" office:date-value="2017-12-01"/></table:table-row></table:table>"#;
    let (wb, _) = read_ods(&styled_package(STYLES, automatic, cell)).unwrap();
    assert_eq!(wb.styles.get(wb.sheets[0].style_id(CellRef::new(0, 0))).num_fmt.as_str(), "dd/mm/yy");
}

#[test]
fn columns_rows_and_the_styles_of_blank_cells() {
    use gridcraft_model::Visibility;
    let automatic = r##"
      <style:style style:name="ta1" style:family="table"><style:table-properties table:display="false" style:writing-mode="rl-tb" table:tab-color="#ff0000"/></style:style>
      <style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="2in"/></style:style>
      <style:style style:name="co2" style:family="table-column"><style:table-column-properties style:column-width="1in"/></style:style>
      <style:style style:name="ro1" style:family="table-row"><style:table-row-properties style:row-height="0.529cm" style:use-optimal-row-height="true"/></style:style>
      <style:style style:name="ro2" style:family="table-row"><style:table-row-properties style:row-height="30pt" style:use-optimal-row-height="false"/></style:style>
      <style:style style:name="yellow" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:background-color="#ffff00"/></style:style>
      <style:style style:name="blue" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:background-color="#0000ff"/></style:style>"##;
    let bytes = styled_package(
        STYLES,
        automatic,
        r#"<table:table table:name="A" table:style-name="ta1">
          <table:table-column table:style-name="co1" table:default-cell-style-name="yellow"/>
          <table:table-column-group table:display="false"><table:table-column table:style-name="co1" table:number-columns-repeated="2" table:default-cell-style-name="Default"/></table:table-column-group>
          <table:table-column table:style-name="co2" table:number-columns-repeated="16381" table:default-cell-style-name="Default"/>
          <table:table-row table:style-name="ro2"><table:table-cell/><table:table-cell table:style-name="blue" table:number-columns-repeated="2"/><table:table-cell table:number-columns-repeated="16381"/></table:table-row>
          <table:table-row-group><table:table-row table:style-name="ro1"><table:table-cell table:style-name="blue" table:number-columns-repeated="16384"/></table:table-row></table:table-row-group>
          <table:table-row table:style-name="ro1" table:visibility="collapse"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>
          <table:table-row table:style-name="ro1" table:number-rows-repeated="1048573"><table:table-cell table:number-columns-repeated="16384"/></table:table-row>
        </table:table>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    let s = &wb.sheets[0];
    assert_eq!((s.visibility, s.right_to_left, s.tab_color), (Visibility::Hidden, true, Some(Color::Rgb(0xff0000))));
    assert_eq!((s.default_col_width, s.default_row_height), (96.0, 20.0));
    assert_eq!((s.cols.len(), s.rows.len()), (4, 3), "{:?} {:?}", s.cols, s.rows);
    let c = &s.cols[&1];
    assert_eq!((c.size, c.hidden, c.outline, c.custom), (Some(192.0), true, 1, true));
    assert!(s.cols[&3].collapsed);
    assert_eq!((s.rows[&0].size, s.rows[&0].custom), (Some(40.0), true));
    assert_eq!((s.rows[&1].size, s.rows[&1].outline, s.rows[&2].hidden), (None, 1, true));
    let fill = |r, c| wb.styles.get(s.style_id(CellRef::new(r, c))).fill.fg;
    let (yellow, blue) = (Color::Rgb(0xffff00), Color::Rgb(0x0000ff));
    assert_eq!([fill(0, 0), fill(0, 1), fill(0, 2), fill(0, 3)], [yellow, blue, blue, Color::Auto]);
    assert_eq!([fill(1, 0), fill(1, 9000), fill(500, 0), fill(500, 1)], [blue, blue, yellow, Color::Auto]);
    assert_eq!(s.cells.len(), 2, "whole rows and columns are formats, not cells");
}

#[test]
fn merged_cells_have_their_borders_along_each_edge() {
    let automatic = r##"<style:style style:name="box" style:family="table-cell"><style:table-cell-properties fo:border="1.76pt solid #000000"/></style:style>
      <style:style style:name="other" style:family="table-cell"><style:table-cell-properties fo:border="2.49pt solid #000000"/></style:style>"##;
    let bytes = styled_package(
        STYLES,
        automatic,
        r#"<table:table table:name="A">
          <table:table-row><table:table-cell table:style-name="box" table:number-columns-spanned="2" table:number-rows-spanned="2" office:value-type="float" office:value="1"/><table:covered-table-cell table:style-name="other"/></table:table-row>
          <table:table-row><table:covered-table-cell/><table:covered-table-cell/></table:table-row></table:table>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    let sides = |r, c| {
        let b = wb.styles.get(wb.sheets[0].style_id(CellRef::new(r, c))).borders;
        [b.left, b.top, b.right, b.bottom].map(|l| l.style.width())
    };
    assert_eq!([sides(0, 0), sides(0, 1), sides(1, 0), sides(1, 1)], [[2., 2., 0., 0.], [0., 2., 2., 0.], [2., 0., 0., 2.], [0., 0., 2., 2.]]);
}

#[test]
fn text_with_several_formats() {
    let automatic = r##"<style:style style:name="T1" style:family="text"><style:text-properties fo:font-weight="bold"/></style:style>
      <style:style style:name="T2" style:family="text"><style:text-properties fo:color="#112233"/></style:style>"##;
    let bytes = styled_package(
        STYLES,
        automatic,
        r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="string"><text:p>uno <text:span text:style-name="T1">dos</text:span></text:p><text:p><text:span text:style-name="T1">tres</text:span><text:span text:style-name="T2"> 4</text:span></text:p></table:table-cell></table:table-row></table:table>"#,
    );
    let (wb, _) = read_ods(&bytes).unwrap();
    let cell = wb.sheets[0].cells.get(CellRef::new(0, 0)).unwrap();
    let spans: Vec<_> =
        cell.rich_text().unwrap().spans().into_iter().map(|(t, r)| (t.to_string(), r.font.as_ref().is_some_and(|f| f.bold))).collect();
    assert_eq!(spans, [("uno ".to_string(), false), ("dos\ntres".into(), true), (" 4".into(), false)]);
}

#[test]
fn hidden_rows_to_the_end_are_the_sheets() {
    let bytes = ods(
        r#"<table:table table:name="A"><table:table-row table:number-rows-repeated="3"><table:table-cell office:value-type="float" office:value="1"/></table:table-row><table:table-row table:number-rows-repeated="1048572" table:visibility="collapse"><table:table-cell/></table:table-row><table:table-row table:visibility="collapse"><table:table-cell/></table:table-row></table:table>"#,
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    let s = &wb.sheets[0];
    assert_eq!([0, 2, 3, 1_048_575].map(|r| s.is_row_hidden(r)), [false, false, true, true]);
    assert_eq!((s.rows.len(), report.warnings.len()), (3, 1), "{:?}", report.warnings);
}

#[test]
fn links_and_notes_of_cells() {
    let bytes = styled_package(
        STYLES,
        "",
        r##"<table:table table:name="a/b"><table:table-row>
          <table:table-cell office:value-type="string"><text:p>ver <text:a xlink:href="#'a/b'.B2" office:title="pista">aquí</text:a></text:p></table:table-cell>
          <table:table-cell office:value-type="string" table:number-columns-repeated="2"><text:p><text:a xlink:href="https://a.org/x?y=1">a</text:a><text:a xlink:href="https://b.org">b</text:a></text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p><text:a xlink:href="#Mi%20hoja">c</text:a></text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p><text:a xlink:href="../otro.ods#Hoja1">d</text:a></text:p></table:table-cell>
          <table:table-cell office:value-type="string"><text:p><text:a xlink:href="#A5.1.C3">e</text:a></text:p></table:table-cell>
          <table:table-cell><office:annotation office:display="true" svg:width="150pt" svg:height="60pt" svg:x="330pt" svg:y="15pt"><dc:creator>Ana</dc:creator><dc:date>2026-01-02T00:00:00</dc:date><text:p>uno</text:p><text:p>dos <text:span>tres</text:span></text:p></office:annotation></table:table-cell>
        </table:table-row></table:table><table:table table:name="Mi hoja"/><table:table table:name="A5.1"/>"##,
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    let sh = &wb.sheets[0];
    let links: Vec<_> = sh.hyperlinks.iter().map(|(at, l)| (at.col, l.target.as_str(), l.external, l.tooltip.as_deref())).collect();
    assert_eq!(
        links,
        [
            (0, "ab!B2", false, Some("pista")),
            (1, "https://a.org/x?y=1", true, None),
            (2, "https://a.org/x?y=1", true, None),
            (3, "'Mi hoja'!A1", false, None),
            (4, "otro.ods#Hoja1", true, None),
            (5, "A5.1!C3", false, None),
        ]
    );
    let note = &sh.comments[&CellRef::new(0, 6)];
    assert_eq!((note.author.as_str(), note.text.as_str(), note.visible), ("Ana", "uno\ndos tres", true));
    let b = note.note_box.unwrap();
    assert_eq!(b.size_pt, Some((150.0, 60.0)));
    assert_eq!((b.from.row, b.to.row), (1, 5), "15 and 75 points down, over rows of 12.8");
    assert!(sh.cell(CellRef::new(0, 6)).is_none());
    assert_eq!(report.left_out, [(crate::LeftOut::Links, 1)].into());
    assert_eq!(crate::LeftOut::counts(&report.warnings), report.left_out);
    assert!(report.warnings.iter().any(|w| w.starts_with("1 links")));
}

#[test]
fn validations_of_each_kind() {
    use gridcraft_model::{CfOperator, ErrorStyle, ValidationKind};
    let v = |name: &str, condition: &str, rest: &str| {
        format!(
            r#"<table:content-validation table:name="{name}" table:condition="{condition}" table:base-cell-address="Uno.B2" {rest}</table:content-validation>"#
        )
    };
    let list = [
        v("lista", "of:cell-content-is-in-list(&quot;sí&quot;;&quot;no&quot;)", r#"table:display-list="none">"#),
        v("rango", "of:cell-content-is-in-list([$Dos.$A$1:.$A$9])", ">"),
        v(
            "entero",
            "of:cell-content-is-whole-number() and cell-content-is-between([.A2],10)",
            r#"table:allow-empty-cell="false"><table:help-message table:title="t" table:display="true"><text:p>uno</text:p><text:p>dos</text:p></table:help-message><table:error-message table:message-type="warning" table:display="true"><text:p>mal</text:p></table:error-message>"#,
        ),
        v("largo", "of:cell-content-text-length()&lt;=8", ">"),
        v("propia", "of:is-true-formula(AND([.B2]&gt;0;[.B2]&lt;[.C$1]))", ">"),
        v("coma", "of:cell-content-is-in-list(&quot;a,b&quot;;&quot;c&quot;)", ">"),
    ]
    .concat();
    let cell = |n: &str| format!(r#"<table:table-cell table:content-validation-name="{n}"/>"#);
    let row = format!("<table:table-row><table:table-cell/>{}</table:table-row>", ["entero", "entero", "largo", "lista", "coma"].map(cell).concat());
    let bytes = styled_package(
        STYLES,
        "",
        &format!(
            r#"<table:content-validations>{list}</table:content-validations><table:table table:name="Uno"><table:table-row/>{row}{row}
            <table:table-row table:number-rows-repeated="1048573">{}</table:table-row></table:table><table:table table:name="Dos"><table:table-row><table:table-cell table:content-validation-name="rango"/></table:table-row></table:table>"#,
            cell("propia")
        ),
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    let got: Vec<_> = wb.sheets[0]
        .validations
        .iter()
        .map(|v| (v.ranges.iter().map(|r| r.a1()).collect::<Vec<_>>().join(" "), v.kind, v.op, v.f1.as_str(), v.f2.as_deref()))
        .collect();
    let between = CfOperator::Between;
    assert_eq!(
        got,
        [
            ("B2:C3".into(), ValidationKind::Whole, between, "A2", Some("10")),
            ("D2:D3".into(), ValidationKind::TextLength, CfOperator::LessOrEqual, "8", None),
            ("E2:E3".into(), ValidationKind::List, between, "\"sí,no\"", None),
            ("A4:A1048576".into(), ValidationKind::Custom, between, "AND(A4>0,A4<B$1)", None),
        ]
    );
    let v = &wb.sheets[0].validations[0];
    assert!(!v.allow_blank && v.show_input && v.show_error && v.error_style == ErrorStyle::Warning);
    assert_eq!((v.input_title.as_str(), v.input_message.as_str(), v.error_message.as_str()), ("t", "uno\ndos", "mal"));
    assert!(!wb.sheets[0].validations[2].in_cell_dropdown);
    assert_eq!(wb.sheets[1].validations[0].f1, "=$A$1:$A$9".replace('=', "=Dos!"));
    assert_eq!(report.left_out, [(crate::LeftOut::Validations, 1)].into());
}

/// A sheet whose cells have styles with conditions, and LibreOffice's own list.
fn with_conditions(formats: &str) -> (gridcraft_model::Workbook, crate::ReadReport) {
    let automatic = r##"<style:style style:name="rojo" style:family="table-cell" style:parent-style-name="Default"><style:table-cell-properties fo:background-color="#ff0000"/><style:text-properties fo:font-weight="normal" fo:color="#ffffff"/></style:style>
      <style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default"><style:map style:condition="cell-content()&gt;5" style:apply-style-name="rojo" style:base-cell-address="Uno.A1"/><style:map style:condition="is-true-formula([.B1]=1)" style:apply-style-name="rojo" style:base-cell-address="Uno.A1"/></style:style>"##;
    let bytes = styled_package(
        STYLES,
        automatic,
        &format!(
            r#"<table:table table:name="Uno"><table:table-column table:default-cell-style-name="ce1"/><table:table-column table:number-columns-repeated="16383"/><table:table-row table:number-rows-repeated="3"><table:table-cell table:number-columns-repeated="2"/><table:table-cell table:style-name="ce1"/></table:table-row>{formats}</table:table>"#
        ),
    );
    read_ods(&bytes).unwrap()
}

#[test]
fn conditional_formats_of_the_styles() {
    use gridcraft_model::{CfOperator, CfRule};
    let (wb, _) = with_conditions("");
    let sh = &wb.sheets[0];
    let ranges: Vec<_> = sh.cond_formats.iter().map(|c| (c.ranges.iter().map(|r| r.a1()).collect::<Vec<_>>().join(" "), c.priority)).collect();
    assert_eq!(ranges, [("A1:A3 C1:C3".into(), 1), ("A1:A3 C1:C3".into(), 2)]);
    let CfRule::CellIs { op: CfOperator::Greater, a, b: None, style } = &sh.cond_formats[0].rule else { panic!("{:?}", sh.cond_formats[0]) };
    assert_eq!(a, "5");
    // The style changes what it states and no more.
    assert_eq!(
        (style.fill.fg, style.font.color, style.dxf_stated.bold, style.dxf_stated.size),
        (Color::Rgb(0xff0000), Color::Rgb(0xffffff), true, false)
    );
    assert!(matches!(&sh.cond_formats[1].rule, CfRule::Expression { formula, .. } if formula == "B1=1"));
}

#[test]
fn conditional_formats_of_the_sheet() {
    use gridcraft_model::{CfOperator, CfRule, CfValueKind};
    let c = |v: &str| format!(r#"<calcext:condition calcext:apply-style-name="rojo" calcext:value="{v}" calcext:base-cell-address="Uno.D9"/>"#);
    let formats = format!(
        r##"<calcext:conditional-formats><calcext:conditional-format calcext:target-range-address="Uno.D9:Uno.E9 Uno.C4:Uno.C4">{}</calcext:conditional-format>
        <calcext:conditional-format calcext:target-range-address="Uno.F1:Uno.F9">
          <calcext:color-scale><calcext:color-scale-entry calcext:value="0" calcext:type="minimum" calcext:color="#ff0000"/><calcext:color-scale-entry calcext:value="50" calcext:type="percentile" calcext:color="#00ff00"/></calcext:color-scale>
          <calcext:data-bar calcext:positive-color="#638ec6"><calcext:formatting-entry calcext:value="0" calcext:type="auto-minimum"/><calcext:formatting-entry calcext:value="=[.$K$7]" calcext:type="formula"/></calcext:data-bar>
          <calcext:icon-set calcext:icon-set-type="3Arrows"><calcext:formatting-entry calcext:show-value="false" calcext:value="0" calcext:type="percent"/><calcext:formatting-entry calcext:value="33" calcext:type="percent"/><calcext:formatting-entry calcext:value="7" calcext:type="number"/></calcext:icon-set>
          <calcext:date-is calcext:style="rojo" calcext:date="last-7-days"/>
        </calcext:conditional-format></calcext:conditional-formats>"##,
        [
            "!=[.C4]",
            "not-between(1,MAX([.A1:.A2];3))",
            "contains-text(&quot;&quot;x&quot;&quot;)",
            "begins-with([.$A$1])",
            "top-percent(5)",
            "duplicate",
            "OR(#ref!)"
        ]
        .map(c)
        .concat()
    );
    let (wb, report) = with_conditions(&formats);
    let rules: Vec<&CfRule> = wb.sheets[0].cond_formats.iter().map(|c| &c.rule).collect();
    assert!(matches!(rules[0], CfRule::CellIs { op: CfOperator::NotEqual, a, .. } if a == "C4"));
    assert!(matches!(rules[1], CfRule::CellIs { op: CfOperator::NotBetween, a, b: Some(b), .. } if a == "1" && b == "MAX(A1:A2,3)"));
    assert!(matches!(rules[2], CfRule::ContainsText { text, .. } if text == "\"x\""));
    assert!(matches!(rules[3], CfRule::Expression { formula, .. } if formula == "LEFT(C4,LEN($A$1))=$A$1"));
    assert!(matches!(rules[4], CfRule::Top10 { bottom: false, percent: true, rank: 5, .. }) && matches!(rules[5], CfRule::Duplicate { .. }));
    assert!(matches!(rules[6], CfRule::ColorScale { stops } if stops[1] == (CfValueKind::Percentile(50.0), Color::Rgb(0x00ff00))));
    assert!(
        matches!(rules[7], CfRule::DataBar { min: CfValueKind::Min, max: CfValueKind::Formula(f), gradient: true, show_value: true, .. } if f == "$K$7")
    );
    assert!(matches!(rules[8], CfRule::IconSet { thresholds, reverse: false, show_value: false, .. } if thresholds[2] == CfValueKind::Number(7.0)));
    assert!(matches!(rules[9], CfRule::TimePeriod { period, .. } if period == "last7Days"));
    assert_eq!(rules.len(), 10);
    assert_eq!(report.left_out, [(crate::LeftOut::ConditionalFormats, 1)].into());
}

#[test]
fn print_settings_from_the_master_page() {
    use gridcraft_model::{Orientation, PageOrder};
    let styles = format!(
        r##"{STYLES}<office:automatic-styles>
          <style:style style:name="MT1" style:family="text"><style:text-properties fo:font-family="Arial" fo:font-weight="bold" fo:font-size="8pt"/></style:style>
          <style:page-layout style:name="pm1"><style:page-layout-properties fo:page-width="29.7cm" fo:page-height="21.001cm" style:print-orientation="landscape" fo:margin-top="1.27cm" fo:margin-bottom="2.54cm" fo:margin-left="2.54cm" fo:margin-right="1.27cm" style:print-page-order="ltr" style:first-page-number="3" style:scale-to-X="1" style:table-centering="both" style:print="grid headers objects"/>
          <style:header-style><style:header-footer-properties fo:min-height="1.27cm" fo:margin-bottom="0.25cm"/></style:header-style></style:page-layout></office:automatic-styles>
        <office:master-styles><style:master-page style:name="mp1" style:page-layout-name="pm1">
          <style:header><style:region-left><text:p>A &amp; B</text:p></style:region-left><style:region-right><text:p>P <text:page-number>1</text:page-number>/<text:page-count>9</text:page-count></text:p><text:p><text:span text:style-name="MT1">2020 <text:sheet-name>?</text:sheet-name></text:span></text:p></style:region-right></style:header>
          <style:header-left><text:p><text:date>x</text:date></text:p></style:header-left>
          <style:footer style:display="false"><text:p>no</text:p></style:footer>
        </style:master-page></office:master-styles>"##
    );
    let automatic = r#"<style:style style:name="ta1" style:family="table" style:master-page-name="mp1"/><style:style style:name="salto" style:family="table-row"><style:table-row-properties fo:break-before="page"/></style:style>"#;
    let row = "<table:table-row><table:table-cell/></table:table-row>";
    let bytes = styled_package(
        &styles,
        automatic,
        &format!(
            r#"<table:table table:name="Uno" table:style-name="ta1" table:print-ranges="Uno.A1:Uno.C9 Uno.E1:Uno.E2"><table:table-header-rows>{row}{row}</table:table-header-rows>{row}<table:table-row table:style-name="salto"/></table:table>"#
        ),
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    let p = &wb.sheets[0].print;
    assert_eq!(
        (p.orientation, p.paper.as_str(), p.page_order, p.first_page_number, p.fit_to),
        (Orientation::Landscape, "A4", PageOrder::OverThenDown, Some(3), Some((1, 0)))
    );
    assert!(p.center_h && p.center_v && p.gridlines && p.headings && !p.excluded);
    let margins = p.margins.map(|m| (m * 100.0).round());
    assert_eq!(margins, [100.0, 50.0, 100.0, 100.0, 50.0, 30.0]);
    assert_eq!(p.header, "&LA && B&RP &P/&N\n&\"Arial,Bold\"&8 2020 &A");
    assert_eq!((p.even_header.as_str(), p.footer.as_str(), p.different_odd_even), ("&C&D", "", true));
    assert_eq!((p.print_area.map(|r| r.a1()), p.title_rows, p.row_breaks.as_slice()), (Some("A1:C9".into()), Some((0, 1)), &[3][..]));
    assert_eq!(report.left_out, [(crate::LeftOut::PrintRanges, 1)].into());
}

#[test]
fn protection_filters_and_drawings_left_out() {
    use gridcraft_model::{FilterCriterion, PasswordHash};
    let cell = |t: &str| format!(r#"<table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell>"#);
    let row = format!("<table:table-row>{}</table:table-row>", ["uno", "dos", "tres"].map(cell).concat());
    let tables = format!(
        r#"<table:table table:name="Uno" table:protected="true" table:protection-key="0r544YJxaEHLnR2rV/D0oo1FggQ=" table:protection-key-digest-algorithm="http://docs.oasis-open.org/office/ns/table/legacy-hash-excel" loext:protection-key-digest-algorithm-2="http://www.w3.org/2000/09/xmldsig#sha1"><loext:table-protection loext:select-unprotected-cells="true" loext:insert-rows="true"/>
        <table:shapes><draw:frame><draw:object draw:notify-on-update-of-ranges="Uno.A1:Uno.B2"/><draw:image/></draw:frame><draw:custom-shape/></table:shapes>{row}{row}
        <table:table-row><table:table-cell><draw:frame><draw:image/></draw:frame></table:table-cell></table:table-row></table:table>
        <table:table table:name="Dos" table:protected="true" table:protection-key="x">{row}{row}</table:table>
        <table:database-ranges>
          <table:database-range table:name="__Anonymous_Sheet_DB__0" table:target-range-address="Uno.A1:Uno.C2" table:display-filter-buttons="true"><table:filter><table:filter-and>
            <table:filter-or><table:filter-condition table:field-number="0" table:value="uno" table:operator="="><table:filter-set-item table:value="uno"/><table:filter-set-item table:value=""/></table:filter-condition></table:filter-or>
            <table:filter-condition table:field-number="1" table:value="d*" table:operator="contains"/><table:filter-condition table:field-number="1" table:operator="!empty"/>
            <table:filter-condition table:field-number="2" table:value="x" table:operator="match"/></table:filter-and></table:filter></table:database-range>
          <table:database-range table:name="Tabla1" table:target-range-address="Dos.A1:Dos.C2" table:display-filter-buttons="true"/>
        </table:database-ranges><table:data-pilot-tables><table:data-pilot-table/></table:data-pilot-tables>"#
    );
    let (wb, report) = read_ods(&styled_package(STYLES, "", &tables)).unwrap();
    let p = wb.sheets[0].protection.as_ref().unwrap();
    assert_eq!(
        (&p.password, p.select_locked, p.select_unlocked, p.insert_rows, p.delete_rows),
        (&Some(PasswordHash::Legacy(0xB5A2)), false, true, true, false)
    );
    assert!(wb.sheets[1].protection.as_ref().is_some_and(|p| p.password.is_none() && p.select_locked));
    let f = wb.sheets[0].autofilter.as_ref().unwrap();
    assert_eq!(f.range.a1(), "A1:C2");
    assert_eq!(
        f.criteria,
        [
            (0, FilterCriterion::Values { values: vec!["uno".into()], blanks: true, identities: vec![] }),
            (1, FilterCriterion::Custom { a: ("=".into(), "*d~**".into()), b: Some(("<>".into(), String::new())), and: true }),
        ]
    );
    let t = &wb.sheets[1].tables[0];
    assert_eq!((t.name.as_str(), t.range.a1(), t.columns.len()), ("Tabla1", "A1:C2".into(), 3));
    use crate::LeftOut::*;
    assert_eq!(report.left_out, [(Filters, 1), (Passwords, 1), (PivotTables, 1), (Charts, 1), (Images, 1), (Shapes, 1)].into());
    // Every count is a sentence too, its number first.
    assert_eq!(report.warnings.iter().filter(|w| w.starts_with("1 ")).count(), 6);
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    assert_eq!(
        (&again.sheets[0].autofilter, &again.sheets[0].protection, again.sheets[1].tables.len()),
        (&wb.sheets[0].autofilter, &wb.sheets[0].protection, 1)
    );
}

#[test]
fn how_the_document_was_shown() {
    let item = |name: &str, value: &str| format!(r#"<config:config-item config:name="{name}">{value}</config:config-item>"#);
    let sheet = |name: &str, items: &[(&str, &str)]| {
        let items: String = items.iter().map(|(n, v)| item(n, v)).collect();
        format!(r#"<config:config-item-map-entry config:name="{name}">{items}</config:config-item-map-entry>"#)
    };
    let uno = sheet(
        "a/b",
        &[
            ("CursorPositionX", "4"),
            ("CursorPositionY", "9"),
            ("HorizontalSplitMode", "0"),
            ("VerticalSplitMode", "2"),
            ("VerticalSplitPosition", "2"),
            ("PositionBottom", "7"),
            ("ZoomValue", "85"),
            ("ShowGrid", "false"),
        ],
    );
    let dos = sheet("Dos", &[("PositionBottom", "30"), ("PositionLeft", "3"), ("ZoomValue", "120")]);
    let settings = format!(
        r#"<config:config-item-set config:name="ooo:view-settings"><config:config-item-map-indexed config:name="Views"><config:config-item-map-entry>{}{}
        <config:config-item-map-named config:name="Tables">{uno}{dos}</config:config-item-map-named></config:config-item-map-entry></config:config-item-map-indexed></config:config-item-set>"#,
        item("ActiveTable", "Dos"),
        item("ShowZeroValues", "false")
    );
    let (wb, _) = read_ods(&full_package(STYLES, "", r#"<table:table table:name="a/b"/><table:table table:name="Dos"/>"#, &settings)).unwrap();
    let (a, b) = (&wb.sheets[0], &wb.sheets[1]);
    assert_eq!(
        (a.freeze, a.view_active, a.view_top_left, a.zoom, a.show_gridlines),
        (Some((2, 0)), CellRef::new(9, 4), CellRef::new(7, 0), 85, false)
    );
    assert_eq!((b.freeze, b.view_top_left, b.zoom, b.show_gridlines, b.show_zeros), (None, CellRef::new(30, 3), 120, true, false));
    assert_eq!(wb.active_sheet(), 1);
}

const CHART_STYLES: &str = r##"<office:document-styles XMLNS><office:styles><draw:gradient draw:name="G1" draw:style="linear" draw:start-color="#3e7fcc" draw:end-color="#a4c1ff" draw:angle="180deg"/><draw:stroke-dash draw:name="D1" draw:dots1="1" draw:dots1-length="300%" draw:distance="100%"/></office:styles></office:document-styles>"##;

/// Columns of a gradient beside a dashed line on an axis of its own, with a trend line.
const CHART: &str = r##"<office:document-content XMLNS><office:automatic-styles>
  <number:percentage-style style:name="N10"><number:number number:decimal-places="0" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style>
  <style:style style:name="ch1" style:family="chart"><style:graphic-properties draw:stroke="none"/></style:style>
  <style:style style:name="ch2" style:family="chart"><style:chart-properties style:rotation-angle="0"/><style:text-properties fo:color="#ff0000" fo:font-size="18pt" fo:font-weight="bold"/></style:style>
  <style:style style:name="ch3" style:family="chart"><style:chart-properties chart:stacked="true" chart:treat-empty-cells="use-zero"/></style:style>
  <style:style style:name="ch4" style:family="chart" style:data-style-name="N10"><style:chart-properties chart:minimum="-1" chart:maximum="4" chart:interval-major="0.5" chart:gap-width="30" chart:tick-marks-major-outer="false" chart:link-data-style-to-source="false"/></style:style>
  <style:style style:name="ch5" style:family="chart"><style:chart-properties chart:data-label-number="value" chart:label-position="center"/><style:graphic-properties draw:stroke="none" draw:fill="gradient" draw:fill-gradient-name="G1"/></style:style>
  <style:style style:name="ch6" style:family="chart"><style:graphic-properties draw:fill-color="#601a5e"/></style:style>
  <style:style style:name="ch7" style:family="chart"><style:chart-properties chart:symbol-type="named-symbol" chart:symbol-name="arrow-up" chart:symbol-width="7pt" chart:interpolation="cubic-spline"/><style:graphic-properties draw:stroke="dash" draw:stroke-dash="D1" svg:stroke-width="2pt" svg:stroke-color="#00ff00"/></style:style>
  <style:style style:name="ch8" style:family="chart"><style:chart-properties chart:regression-type="polynomial" loext:regression-max-degree="3"/></style:style>
</office:automatic-styles><office:body><office:chart>
<chart:chart svg:width="10cm" svg:height="5cm" chart:class="chart:bar" chart:style-name="ch1">
  <chart:title svg:x="1cm" svg:y="1cm" chart:style-name="ch2"><text:p>Ventas &amp; más</text:p></chart:title><chart:legend chart:legend-position="top"/>
  <chart:plot-area chart:style-name="ch3"><chart:coordinate-region svg:x="1cm" svg:y="0.5cm" svg:width="8cm" svg:height="4cm"/>
    <chart:axis chart:dimension="x" chart:name="primary-x"><chart:categories table:cell-range-address="Uno.A1:Uno.A2"/></chart:axis>
    <chart:axis chart:dimension="y" chart:name="primary-y" chart:style-name="ch4"><chart:title><text:p>Euros</text:p></chart:title><chart:grid chart:class="major"/></chart:axis>
    <chart:axis chart:dimension="y" chart:name="secondary-y"/>
    <chart:series chart:style-name="ch5" chart:class="chart:bar" chart:attached-axis="primary-y" chart:values-cell-range-address="Uno.B1:Uno.B2" chart:label-cell-address="'O''tra'.C1:'O''tra'.C1"><chart:data-point/><chart:data-point chart:style-name="ch6"/></chart:series>
    <chart:series chart:style-name="ch7" chart:class="chart:line" chart:attached-axis="secondary-y" chart:values-cell-range-address="'file:///C:/x.xls'#Uno.C1:'file:///C:/x.xls'#Uno.C2" loext:label-string="&quot;Meta&quot;"><chart:regression-curve chart:style-name="ch8"><chart:equation chart:display-r-square="true"/></chart:regression-curve><chart:data-point chart:repeated="2"/></chart:series>
  </chart:plot-area>
  <table:table table:name="local-table"><table:table-rows>
    <table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="7.5"><text:p>7.5</text:p><draw:g><svg:desc>'file:///C:/x.xls'#Uno.C1:'file:///C:/x.xls'#Uno.C2</svg:desc></draw:g></table:table-cell></table:table-row>
    <table:table-row><table:table-cell/><table:table-cell office:value-type="float" office:value="NaN"/></table:table-row></table:table-rows></table:table>
</chart:chart></office:chart></office:body></office:document-content>"##;

#[test]
fn charts_with_the_look_the_document_gives_them() {
    use gridcraft_model::{AnchorMode, ChartKind, LegendPos, TrendlineKind};
    let n = |v: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{v}"><text:p>{v}</text:p></table:table-cell>"#);
    let frame = r#"<draw:frame table:end-cell-address="Uno.F20" svg:x="5cm" svg:y="1cm" svg:width="10cm" svg:height="5cm"><draw:object xlink:href="./Object 1" draw:notify-on-update-of-ranges="Uno.A1:Uno.B2"/><draw:image xlink:href="./ObjectReplacements/Object 1"/></draw:frame>"#;
    let tables = format!(
        r#"<table:table table:name="Uno"><table:table-row>{}{}</table:table-row><table:table-row>{}{}<table:table-cell>{frame}</table:table-cell></table:table-row></table:table><table:table table:name="O'tra"/>"#,
        n(2020),
        n(5),
        n(2021),
        n(6)
    );
    let package = package_with(STYLES, "", &tables, "", &[("Object 1/content.xml", CHART), ("Object 1/styles.xml", CHART_STYLES)]);
    let (wb, report) = read_ods(&package).unwrap();
    assert_eq!(report.left_out, [].into());
    let s = &wb.sheets[0];
    let c = &s.charts[0];
    assert_eq!((c.kind, c.title.as_deref(), c.y_title.as_deref(), c.legend), (ChartKind::Combo, Some("Ventas & más"), Some("Euros"), LegendPos::Top));
    assert!(c.gridlines && c.data_labels);
    // Five centimeters from the corner of C2.
    let px = 96.0 / 2.54;
    let left = s.col_left(c.anchor.cell.col) + f64::from(c.anchor.dx);
    assert!((left - s.col_left(2) - 5.0 * px).abs() < 0.1 && c.anchor.dx < s.col_width(c.anchor.cell.col));
    assert!((f64::from(c.anchor.width) - 10.0 * px).abs() < 0.1);
    assert_eq!(c.anchor.mode, AnchorMode::MoveAndSize);
    let [bars, line] = c.series.as_slice() else { panic!("{:?}", c.series) };
    assert_eq!(
        (bars.name.as_deref(), bars.categories.as_deref(), bars.values.as_str(), bars.color, bars.secondary),
        (Some("'O''tra'!$C$1"), Some("Uno!$A$1:$A$2"), "Uno!$B$1:$B$2", Some(Color::Rgb(0x3E7FCC)), false)
    );
    assert_eq!((bars.kind, bars.point_colors.as_slice()), (Some(ChartKind::ColumnStacked), [(1, Color::Rgb(0x601A5E))].as_slice()));
    // The other document's cells are the values the chart had.
    assert_eq!((line.name.as_deref(), line.values.as_str(), line.color), (Some("Meta"), "{7.5,#N/A}", Some(Color::Rgb(0xFF00))));
    assert_eq!(
        (line.kind, line.secondary, line.smooth, line.trendlines[0].kind),
        (Some(ChartKind::LineMarkers), true, true, TrendlineKind::Polynomial(3))
    );

    // What the model has no place for is in the saved file.
    let saved = write_xlsx(&wb).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(&saved)).unwrap();
    let part = std::io::read_to_string(zip.by_name("xl/charts/chart1.xml").unwrap()).unwrap();
    for x in [
        r#"<c:max val="4"/><c:min val="-1"/>"#,
        r#"<c:majorUnit val="0.5"/>"#,
        r#"<c:gapWidth val="30"/>"#,
        r#"<c:numFmt formatCode="0%" sourceLinked="0"/><c:majorTickMark val="none"/>"#,
        r#"<a:lin ang="16200000" scaled="0"/>"#,
        r#"<a:ln w="25400"><a:solidFill><a:srgbClr val="00FF00"></a:srgbClr></a:solidFill><a:prstDash val="sysDash"/></a:ln>"#,
        r#"<c:symbol val="triangle"/><c:size val="7"/>"#,
        r#"<c:layoutTarget val="inner"/><c:xMode val="edge"/><c:yMode val="edge"/><c:x val="0.1"/><c:y val="0.1"/><c:w val="0.8"/><c:h val="0.8"/>"#,
        r#"<c:dispBlanksAs val="zero"/>"#,
        r#"<a:defRPr sz="1800" b="1">"#,
        r#"<c:dLblPos val="ctr"/>"#,
    ] {
        assert!(part.contains(x), "{x}\n{part}");
    }
    let (again, _) = read_xlsx(&saved).unwrap();
    assert_eq!(again.sheets[0].charts[0].series, c.series);
}

#[test]
fn pictures_shapes_and_groups() {
    use gridcraft_model::{AnchorMode, ShapeKind, ShapeTextAlign, ShapeTextAnchor};
    let automatic = r##"
      <style:style style:name="gr1" style:family="graphic"><style:graphic-properties draw:stroke="none" draw:fill="solid" draw:fill-color="#ffeedd" draw:textarea-vertical-align="middle"/><style:text-properties fo:font-size="14pt"/></style:style>
      <style:style style:name="gr2" style:family="graphic"><style:graphic-properties draw:stroke="solid" svg:stroke-width="2pt" svg:stroke-color="#ff0000" draw:fill="none" draw:marker-end="Flecha" draw:marker-end-width="0.2cm"/></style:style>
      <style:style style:name="P1" style:family="paragraph"><style:paragraph-properties fo:text-align="center"/></style:style>
      <style:style style:name="T1" style:family="text"><style:text-properties fo:color="#0000ff" fo:font-weight="bold"/></style:style>"##;
    let custom = |kind: &str, at: &str, text: &str| {
        format!(
            r#"<draw:custom-shape draw:style-name="gr1" svg:width="4cm" svg:height="2cm" {at}>{text}<draw:enhanced-geometry draw:type="{kind}"/></draw:custom-shape>"#
        )
    };
    let text = r#"<text:p text:style-name="P1"/><text:p text:style-name="P1"><text:span text:style-name="T1">Hola</text:span></text:p>"#;
    let tables = format!(
        r##"<table:table table:name="Uno"><table:shapes>{}<draw:line draw:style-name="gr2" svg:x1="1cm" svg:y1="3cm" svg:x2="4cm" svg:y2="1cm"/></table:shapes>
        <table:table-row><table:table-cell/><table:table-cell table:number-columns-repeated="2">
          <draw:frame draw:z-index="1" svg:x="1cm" svg:y="0cm" svg:width="2cm" svg:height="1cm"><draw:image xlink:href="Pictures/a.svm"/><draw:image xlink:href="Pictures/a.png" draw:mime-type="image/png"/><svg:desc>Logo</svg:desc></draw:frame>
          <draw:g draw:z-index="0">{}{}{}</draw:g><draw:frame><draw:image xlink:href="http://example.com/a.png"/></draw:frame></table:table-cell></table:table-row></table:table>"##,
        custom("ooxml-rect", r#"draw:name="TextBox 1" svg:x="0cm" svg:y="0cm""#, text),
        custom("ooxml-ellipse", r#"draw:transform="rotate (-1.5707963267949) translate (3cm 1cm)""#, ""),
        custom("ooxml-leftBrace", "", ""),
        custom("ooxml-diamond", "", text),
    );
    let (wb, report) = read_ods(&package_with(STYLES, automatic, &tables, "", &[("Pictures/a.svm", "svm"), ("Pictures/a.png", "png")])).unwrap();
    use crate::LeftOut::*;
    assert_eq!(report.left_out, [(Images, 1)].into());
    let s = &wb.sheets[0];
    let [image] = s.images.as_slice() else { panic!("{:?}", s.images) };
    assert_eq!((image.mime.as_str(), image.data.as_slice(), image.alt.as_str()), ("image/png", b"png".as_slice(), "Logo"));
    assert_eq!((image.anchor.cell, image.anchor.mode), (CellRef::new(0, 1), AnchorMode::MoveOnly));
    // Drawings without a place among the others are at the bottom, in the order of the file.
    let [text, line, ellipse, brace, diamond] = s.shapes.as_slice() else { panic!("{:?}", s.shapes) };
    assert_eq!(
        (text.kind, text.text.as_str(), text.fill, text.anchor.mode),
        (ShapeKind::TextBox, "\nHola", Color::Rgb(0xFFEEDD), AnchorMode::Absolute)
    );
    let f = &text.format;
    assert_eq!((f.font_size, f.bold, f.text_color, f.no_line), (Some(14.0), true, Some(Color::Rgb(0xFF)), true));
    assert_eq!((f.align, f.anchor), (Some(ShapeTextAlign::Center), Some(ShapeTextAnchor::Middle)));
    let of = |s: &gridcraft_model::Shape| s.source.0.as_ref().unwrap().xml.clone();
    // A line that climbs is one that falls, upside down.
    let px = 96.0 / 2.54;
    assert_eq!((line.kind, line.line, line.format.line_width_pt), (ShapeKind::Arrow, Color::Rgb(0xFF0000), Some(2.0)));
    assert!((line.anchor.width - 3.0 * px).abs() < 0.1 && (line.anchor.height - 2.0 * px).abs() < 0.1);
    assert!(of(line).contains(r#"<a:xfrm flipV="1">"#) && line.rotation == 0.0);
    // A quarter with the clock about its corner: it hangs from there to the left, and its place is
    // the one it takes so.
    let left = s.col_left(1) + 3.0 * f64::from(px) - 2.0 * f64::from(px);
    let at = s.col_left(ellipse.anchor.cell.col) + f64::from(ellipse.anchor.dx);
    assert!((ellipse.kind, ellipse.rotation) == (ShapeKind::Ellipse, 90.0) && (at - left).abs() < 0.1, "{at} {left} {}", ellipse.rotation);
    assert!(of(brace).contains(r#"prst="leftBrace""#) && of(diamond).contains(r#"prst="diamond""#));
    assert_eq!((diamond.kind, diamond.text.as_str()), (ShapeKind::Rectangle, "\nHola"));
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    assert_eq!((again.sheets[0].images.len(), again.sheets[0].shapes.len()), (1, 5));
}

/// A picture that is cut, with a frame and a link; a figure drawn by hand; text with parts of its
/// own looks; and a name that pointed nowhere.
#[test]
fn drawings_look_as_the_file_says() {
    let automatic = r##"
      <style:style style:name="gr1" style:family="graphic"><style:graphic-properties draw:stroke="solid" svg:stroke-width="1pt" svg:stroke-color="#00ff00" draw:fill="none" fo:clip="rect(0cm, 0cm, 0cm, 24pt)" draw:image-opacity="50%" draw:color-mode="greyscale"/></style:style>
      <style:style style:name="gr2" style:family="graphic"><style:graphic-properties draw:stroke="solid" draw:fill="solid" draw:fill-color="#000000" draw:opacity="40%" fo:padding-left="1pt"/></style:style>
      <style:style style:name="T1" style:family="text"><style:text-properties fo:color="#0000ff" fo:font-weight="bold" fo:font-size="9pt"/></style:style>
      <style:style style:name="T2" style:family="text"><style:text-properties style:text-underline-style="solid" style:text-position="super 58%"/></style:style>"##;
    let figure = |name: &str, path: &str, text: &str| {
        format!(
            r#"<draw:custom-shape draw:name="{name}" draw:style-name="gr2" svg:width="4cm" svg:height="2cm">{text}<draw:enhanced-geometry svg:viewBox="0 0 0 0" draw:type="ooxml-non-primitive" draw:enhanced-path="{path}"/></draw:custom-shape>"#
        )
    };
    let tables = format!(
        r##"<table:table table:name="Uno"><table:shapes><draw:a xlink:href="#Uno.B2"><draw:frame draw:style-name="gr1" svg:width="2cm" svg:height="1cm"><draw:image xlink:href="Pictures/a.gif" draw:mime-type="image/gif"/></draw:frame></draw:a>{}{}
        <draw:custom-shape draw:style-name="gr2" svg:width="4cm" svg:height="2cm"><text:p><text:span text:style-name="T1">Uno</text:span> y <text:span text:style-name="T2">dos</text:span></text:p><draw:enhanced-geometry draw:type="ooxml-roundRect" draw:modifiers="20000"/></draw:custom-shape></table:shapes><table:table-row><table:table-cell/></table:table-row></table:table>"##,
        figure("Mano", "M 0 0 L 10 0 C 10 5 5 10 0 20 Z N", ""),
        figure("Nada", "M", ""),
    );
    let names =
        r##"<table:named-expressions><table:named-expression table:name="Rota" table:expression="[1]datos!#ref!"/></table:named-expressions>"##;
    let (wb, report) =
        read_ods(&package_with(STYLES, automatic, &format!("{tables}{names}"), "", &[("Pictures/a.gif", "GIF89a\x40\0\x20\0")])).unwrap();
    assert!(report.left_out.is_empty(), "{:?}", report.left_out);
    assert_eq!(wb.names.iter().map(|n| (n.name.as_str(), n.formula.as_str())).collect::<Vec<_>>(), [("Rota", "#REF!")]);
    let s = &wb.sheets[0];
    let [image] = s.images.as_slice() else { panic!("{:?}", s.images) };
    let kept = image.source.0.as_ref().unwrap();
    for part in [
        r#"<a:srcRect l="50000"/>"#,
        r#"<a:alphaModFix amt="50000"/>"#,
        "<a:grayscl/>",
        r#"<a:srgbClr val="00FF00"/>"#,
        r#"<a:hlinkClick r:id="rId1"/>"#,
    ] {
        assert!(kept.xml.contains(part), "{part}: {}", kept.xml);
    }
    assert_eq!((kept.links[0].target.as_str(), kept.links[0].external), ("#Uno!B2", false));
    let [hand, text] = s.shapes.as_slice() else { panic!("{:?}", s.shapes) };
    let of = |s: &gridcraft_model::Shape| s.source.0.as_ref().unwrap().xml.clone();
    assert!(of(hand).contains(r#"<a:path w="10" h="20"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:lnTo>"#), "{}", of(hand));
    for part in [
        r#"<a:gd name="adj" fmla="val 20000"/>"#,
        r#"<a:alpha val="40000"/>"#,
        r#" lIns="12700""#,
        r#"sz="900" b="1" i="0"><a:solidFill><a:srgbClr val="0000FF"/>"#,
        // Automatic text is white over a dark fill.
        r#" u="sng" baseline="30000"><a:solidFill><a:srgbClr val="FFFFFF"/>"#,
        "<a:t> y </a:t>",
    ] {
        assert!(of(text).contains(part), "{part}: {}", of(text));
    }
    let (again, _) = read_xlsx(&write_xlsx(&wb).unwrap()).unwrap();
    assert_eq!((again.sheets[0].images.len(), again.sheets[0].shapes.len()), (1, 2));
    assert!(again.sheets[0].images[0].source.0.as_ref().unwrap().xml.contains("srcRect"));
}

/// LibreOffice saves the results of an array formula in the cells it fills: they are the formula's.
#[test]
fn the_results_of_an_array_formula_do_not_block_it() {
    let bytes = ods(r#"<table:table table:name="A">
      <table:table-row><table:table-cell table:number-matrix-rows-spanned="2" table:number-matrix-columns-spanned="2" table:formula="of:={1;2|3;4}" office:value-type="float" office:value="1"/><table:table-cell office:value-type="float" office:value="2"/><table:table-cell office:value-type="float" office:value="7"/></table:table-row>
      <table:table-row><table:table-cell office:value-type="float" office:value="3"/><table:table-cell office:value-type="float" office:value="4"/><table:table-cell office:value-type="float" office:value="8"/></table:table-row>
    </table:table>"#);
    let (wb, _) = read_ods(&bytes).unwrap();
    let value = |r, c| wb.sheets[0].cells.get(CellRef::new(r, c)).map_or(Value::Empty, |c| c.value.clone());
    assert_eq!([value(0, 1), value(1, 0), value(1, 1)], [Value::Empty, Value::Empty, Value::Empty]);
    assert_eq!([value(0, 0), value(0, 2), value(1, 2)], [Value::Number(1.0), Value::Number(7.0), Value::Number(8.0)]);
}

#[test]
fn names_that_are_addresses_in_a_wider_grid() {
    let bytes = ods(r#"<table:table table:name="A"><table:table-row>
        <table:table-cell table:formula="of:=FY2015+Rate2+num1!A1" office:value-type="float" office:value="1"/>
        <table:table-cell table:formula="of:=FY2015*[.C1]" office:value-type="float" office:value="1"/>
        <table:table-cell table:formula="of:=SUM(cat1)" office:value-type="float" office:value="1"/>
      </table:table-row></table:table>
      <table:named-expressions><table:named-expression table:name="FY2015" table:expression="of:=5"/><table:named-expression table:name="Rate2" table:expression="of:=7"/></table:named-expressions>
      <table:database-ranges><table:database-range table:name="cat1" table:target-range-address="A.D1:A.D4"/></table:database-ranges>"#);
    let (wb, _) = read_ods(&bytes).unwrap();
    let names: Vec<_> = wb.names.iter().map(|n| (n.name.as_str(), n.formula.as_str())).collect();
    assert_eq!(names, [("_FY2015", "5"), ("Rate2", "7"), ("_cat1", "A!$D$1:$D$4")]);
    assert_eq!(wb.sheets[0].cell(CellRef::new(0, 1)).unwrap().formula.as_ref().unwrap().text, "_FY2015*C1");
}

#[test]
fn arguments_that_mean_something_else_in_excel() {
    let formulas = [
        ("CHISQDIST(1;2)", "CHISQ.DIST(1,2,TRUE)"),
        ("FDIST(1;2;3)", "F.DIST(1,2,3,TRUE)"),
        ("LOGNORMDIST(1)", "LOGNORMDIST(1,0,1)"),
        ("LOGNORMDIST(1;2;3;FALSE())", "LOGNORM.DIST(1,2,3,FALSE())"),
        ("BETADIST(1;2;3;0;4;TRUE())", "BETA.DIST(1,2,3,TRUE(),0,4)"),
        ("DCOUNT([.A1];0;[.D1])", "DCOUNT(A1,,D1)"),
        ("CEILING([.A1];[.B1])", "CEILING.MATH(A1,B1)"),
        ("SUMPRODUCT([.A1:.A3]=2;(ISNUMBER([.B1:.B3]));[.C1:.C3])", "SUMPRODUCT(--(A1:A3=2),--(ISNUMBER(B1:B3)),C1:C3)"),
        // What Excel evaluates as an array only in an array formula, LibreOffice always does.
        ("SUMPRODUCT(IFERROR([.A1:.A3]*2;0))", "SUMPRODUCT(IFERROR(A1:A3*2,0))"),
        ("MATCH(1;([.A1:.A3]=2)*([.B1:.B3]=3);0)", "MATCH(1,(A1:A3=2)*(B1:B3=3),0)"),
        ("SUM([.A1:.A3]*2)", "SUM(@A1:A3*2)"),
    ];
    let cells: String =
        formulas.iter().map(|(f, _)| format!(r#"<table:table-cell table:formula="of:={f}" office:value-type="float" office:value="1"/>"#)).collect();
    let (wb, _) = read_ods(&row(&cells)).unwrap();
    for (c, (f, expected)) in formulas.iter().enumerate() {
        assert_eq!(wb.sheets[0].cell(CellRef::new(0, c as u32)).unwrap().formula.as_ref().unwrap().text, *expected, "{f}");
    }
}

#[test]
fn a_template_is_read_as_a_spreadsheet() {
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:body><office:spreadsheet><table:table table:name="A"/></office:spreadsheet></office:body></office:document-content>"#;
    let mime: &[u8] = b"application/vnd.oasis.opendocument.spreadsheet-template";
    let bytes = make_zip(&[("mimetype", mime), ("META-INF/manifest.xml", MANIFEST), ("content.xml", content.as_bytes())]);
    assert_eq!(crate::sniff(&bytes), crate::Format::Ods);
    assert_eq!(read_ods(&bytes).unwrap().0.sheets[0].name, "A");
}

#[test]
fn sparklines_of_a_sheet() {
    use gridcraft_model::{Sparkline, SparklineAxis, SparklineEmpty, SparklineGroup, SparklineKind};
    let bytes = styled_package(
        STYLES,
        "",
        r##"<table:table table:name="a/b"><table:table-row><table:table-cell/></table:table-row>
      <calcext:sparkline-groups><calcext:sparkline-group calcext:type="stacked" calcext:display-empty-cells-as="span" calcext:markers="true" calcext:min-axis-type="group" calcext:max-axis-type="custom" calcext:manual-max="7.5" calcext:color-series="#0369a3"><calcext:sparklines>
        <calcext:sparkline calcext:cell-address="'a/b'.A2" calcext:data-range="'a/b'.B1:'a/b'.M1"/><calcext:sparkline calcext:cell-address="'a/b'.A3" calcext:data-range="?"/>
      </calcext:sparklines></calcext:sparkline-group></calcext:sparkline-groups></table:table>"##,
    );
    let (wb, report) = read_ods(&bytes).unwrap();
    let group = SparklineGroup {
        id: 0,
        minimum: Some(SparklineAxis::Group),
        maximum: Some(SparklineAxis::Custom(Some(7.5))),
        empty: Some(SparklineEmpty::Span),
        display_hidden: Some(false),
    };
    let expected = Sparkline {
        cell: CellRef::new(1, 0),
        source: "ab!B1:M1".into(),
        kind: SparklineKind::WinLoss,
        color: Color::Rgb(0x0369a3),
        markers: true,
        group: Some(group),
    };
    assert_eq!(wb.sheets[0].sparklines, [expected]);
    assert_eq!(report.left_out.get(&crate::LeftOut::Sparklines), Some(&1));
}

#[test]
fn pivot_tables_can_be_refreshed_and_saved() {
    use gridcraft_model::{PivotFunc, PivotLayout, PivotShowAs, PivotSort};
    let text = |t: &str| format!(r#"<table:table-cell office:value-type="string"><text:p>{t}</text:p></table:table-cell>"#);
    let number = |n: u32| format!(r#"<table:table-cell office:value-type="float" office:value="{n}"/>"#);
    let row = |cells: String| format!("<table:table-row>{cells}</table:table-row>");
    let member =
        |n: &str, shown: bool| format!(r#"<table:data-pilot-member table:name="{n}" table:display="{shown}" table:show-details="{shown}"/>"#);
    let field = |attrs: &str, level: String| {
        format!(r#"<table:data-pilot-field {attrs}><table:data-pilot-level>{level}</table:data-pilot-level></table:data-pilot-field>"#)
    };
    let list = |members: String, mode: &str| {
        format!(
            r#"<table:data-pilot-subtotals><table:data-pilot-subtotal table:function="auto"/></table:data-pilot-subtotals><table:data-pilot-members>{members}</table:data-pilot-members><table:data-pilot-sort-info table:order="descending" table:sort-mode="{mode}"/><table:data-pilot-layout-info table:layout-mode="outline-subtotals-top"/>"#
        )
    };
    let table = |rest: &str| {
        format!(
            r#"<table:data-pilot-table table:name="Sums" table:grand-total="row" table:show-filter-button="false" table:target-range-address="Data.E1:Data.F6"><table:source-cell-range table:cell-range-address="Data.A1:Data.C1048576"/>{rest}</table:data-pilot-table>"#
        )
    };
    let fields = [
        field(
            r#"table:source-field-name="Zone" table:orientation="page" loext:ignore-selected-page="true" table:selected-page="N""#,
            list([member("N", true), member("S", false)].concat(), "manual"),
        ),
        field(r#"table:source-field-name="Name" table:orientation="row""#, list([member("b", true), member("a", true)].concat(), "manual")),
        field(r#"table:source-field-name="Sales" table:orientation="data" table:function="average" table:display-name="Mean""#, String::new())
            .replace("</table:data-pilot-field>", r#"<table:data-pilot-field-reference table:type="total-percentage"/></table:data-pilot-field>"#),
        field(r#"table:source-field-name="Other" table:orientation="hidden""#, String::new()),
    ]
    .concat();
    let unknown = field(r#"table:source-field-name="Other" table:orientation="row""#, String::new());
    let content = format!(
        r#"<table:table table:name="Data">{}{}<table:table-row table:number-rows-repeated="4"><table:table-cell/></table:table-row></table:table><table:data-pilot-tables>{}{}</table:data-pilot-tables>"#,
        row([text("Name"), text("Zone"), text("Sales")].concat()),
        row([text("a"), text("N"), number(5)].concat()),
        table(&fields),
        table(&unknown),
    );
    let (wb, report) = read_ods(&styled_package(STYLES, "", &content)).unwrap();
    assert_eq!(report.left_out.get(&crate::LeftOut::PivotTables), Some(&1), "one is of a column that the list has not");
    let [pt] = &wb.sheets[0].pivots[..] else { panic!() };
    assert_eq!((pt.name.as_str(), pt.source.as_str()), ("Sums", "Data!$A:$C"));
    assert_eq!((pt.anchor.a1(), pt.last_range.unwrap().a1()), ("E3".into(), "E1:F6".into()));
    assert_eq!((pt.layout, pt.subtotals_top, pt.grand_totals_rows, pt.grand_totals_cols), (PivotLayout::Outline, true, false, true));
    let rows = &pt.rows[0];
    assert_eq!((rows.source_col.as_str(), rows.sort, &rows.item_order[..]), ("Name", PivotSort::None, &["b".to_string(), "a".into()][..]));
    let value = &pt.values[0];
    assert_eq!((value.name.as_str(), value.func, value.show_as), ("Mean", PivotFunc::Average, PivotShowAs::PercentOfGrandTotal));
    assert_eq!((pt.filters[0].source_col.as_str(), pt.filters[0].selected.clone()), ("Zone", Some(vec!["N".to_string()])));

    let saved = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap().0;
    let again = &saved.sheets[0].pivots[0];
    assert_eq!((again.source.as_str(), again.anchor, again.last_range, &again.filters), ("Data!$A:$C", pt.anchor, pt.last_range, &pt.filters));
}

#[test]
fn form_controls_are_shown_and_saved() {
    use gridcraft_model::{ControlKind, KeptControlKind};
    let placed = |id: &str, y: u32| format!(r#"<draw:control draw:control="{id}" svg:x="1in" svg:y="{y}in" svg:width="1in" svg:height="0.25in"/>"#);
    let drawings: String = ["box", "drop", "go", "slide", "text"].iter().zip(1..).map(|(id, y)| placed(id, y)).collect();
    let content = format!(
        r#"<table:table table:name="A b"><office:forms><form:form>
          <form:checkbox form:id="box" form:label="Agreed" form:current-state="checked" form:printable="false"/>
          <form:listbox form:id="drop" form:dropdown="true" form:linked-cell="'A b'.A1" form:source-cell-range="'A b'.A1:'A b'.A3"/>
          <form:button form:id="go" form:name="Go" form:label="Press"/>
          <form:value-range form:id="slide" form:control-implementation="ooo:com.sun.star.form.component.ScrollBar" form:orientation="vertical" form:min-value="5" form:max-value="50" form:value="7" form:linked-cell="'A b'.A2"/>
          <form:formatted-text form:id="text"/>
        </form:form></office:forms><table:shapes>{drawings}</table:shapes>
        <table:table-row><table:table-cell office:value-type="float" office:value="2"/></table:table-row></table:table>"#
    );
    let (wb, report) = read_ods(&styled_package(STYLES, "", &content)).unwrap();
    assert_eq!(report.left_out.get(&crate::LeftOut::Controls), Some(&1), "a box to write in has no place on a sheet");
    let saved = crate::read_xlsx(&crate::write_xlsx(&wb).unwrap()).unwrap().0;
    for wb in [&wb, &saved] {
        let sheet = &wb.sheets[0];
        let kept: Vec<_> = sheet.kept_objects.iter().map(|o| (o.control.as_deref().unwrap(), o.print, o.over)).collect();
        let [(agreed, false, true), (drop, true, true)] = kept[..] else { panic!("{kept:?}") };
        assert_eq!((agreed.kind, agreed.text.as_str(), agreed.state), (KeptControlKind::CheckBox, "Agreed", 1));
        assert_eq!((drop.kind, drop.state), (KeptControlKind::DropDown, 2));
        assert_eq!((drop.link.as_deref(), drop.items.as_deref()), (Some("'A b'!$A$1"), Some("'A b'!$A$1:$A$3")));
        let [go, slide] = &sheet.controls[..] else { panic!() };
        assert_eq!((go.kind, go.text.as_str(), go.name.as_str()), (ControlKind::Button, "Press", "Go"));
        assert_eq!((slide.kind, slide.min, slide.max, slide.value, slide.horizontal), (ControlKind::Slider, 5, 50, 7, false));
        assert_eq!(slide.link.as_deref(), Some("'A b'!$A$2"));
        assert_eq!((slide.anchor.width.round(), slide.anchor.height.round()), (96.0, 24.0));
    }
}

/// Documents made without a screen only say how their sheets show for all of them.
#[test]
fn what_a_document_says_for_all_its_sheets() {
    let automatic = r#"<style:style style:name="ta1" style:family="table"><style:table-properties table:display="false"/></style:style>"#;
    let row = r#"<table:table-row><table:table-cell office:value-type="string"><text:p><text:a xlink:href="mailto:a@example.com">Uno
      dos</text:a></text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>Uno
      dos</text:p></table:table-cell></table:table-row>"#;
    let tables =
        format!(r#"<table:table table:name="Oculta" table:style-name="ta1">{row}</table:table><table:table table:name="Vista">{row}</table:table>"#);
    let item = |name: &str| format!(r#"<config:config-item config:name="{name}" config:type="boolean">false</config:config-item>"#);
    let settings = format!(
        r#"<config:config-item-set config:name="ooo:configuration-settings">{}{}{}</config:config-item-set>"#,
        item("ShowGrid"),
        item("HasColumnRowHeaders"),
        item("ShowZeroValues")
    );
    let (wb, _) = read_ods(&package_with(STYLES, automatic, &tables, &settings, &[])).unwrap();
    assert!(wb.sheets.iter().all(|s| !s.show_gridlines && !s.show_headings && !s.show_zeros && s.show_outline_symbols));
    assert_eq!(wb.active_sheet(), 1);
    // LibreOffice writes the line breaks of a link's text as they are, and those of a text not.
    let text = |col: u32| wb.sheets[1].cells.get(CellRef::new(0, col)).unwrap().value.clone();
    assert_eq!((text(0), text(1)), (Value::text("Uno\n      dos"), Value::text("Uno dos")));
}
