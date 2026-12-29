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
fn ods(tables: &str) -> Vec<u8> {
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
    assert_eq!(wb.sheets[0].cell(CellRef::new(0, 0)).unwrap().formula.as_ref().unwrap().text, "'[1]Hoja1'!B1+1");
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
    assert_eq!(reopened.sheets[0].cell(CellRef::new(0, 0)).unwrap().formula.as_ref().unwrap().text, "'[1]Hoja1'!B1+1");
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
    let xmlns = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0" xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0""#;
    let content = format!(
        "<office:document-content {xmlns}><office:automatic-styles>{automatic}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"
    );
    let styles = format!("<office:document-styles {xmlns}>{styles}</office:document-styles>");
    let settings = format!("<office:document-settings {xmlns}><office:settings>{settings}</office:settings></office:document-settings>");
    make_zip(&[
        ("mimetype", MIME),
        ("META-INF/manifest.xml", MANIFEST),
        ("content.xml", content.as_bytes()),
        ("styles.xml", styles.as_bytes()),
        ("settings.xml", settings.as_bytes()),
    ])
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
          <table:table-cell><office:annotation office:display="true" svg:width="3cm"><dc:creator>Ana</dc:creator><dc:date>2026-01-02T00:00:00</dc:date><text:p>uno</text:p><text:p>dos <text:span>tres</text:span></text:p></office:annotation></table:table-cell>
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
