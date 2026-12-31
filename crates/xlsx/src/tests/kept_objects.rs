//! Shapes and pictures keep in a save what the model doesn't hold, whatever else changes in them.

use gridcraft_model::{Color, GroupPart, ShapeKind, Workbook};

use super::kept_groups::{package, with_parts};
use crate::package::Package;
use crate::{read_xlsx, write_xlsx};

const HEAD: &str = r#"<xdr:wsDr xmlns:xdr="http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#;
const ARROW: &str = r#"<xdr:sp macro="" textlink="Data!$A$1"><xdr:nvSpPr><xdr:cNvPr id="7" name="Next" descr="Go on"><a:hlinkClick r:id="rId1"/></xdr:cNvPr><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm flipH="1"><a:off x="0" y="0"/><a:ext cx="1219200" cy="381000"/></a:xfrm><a:prstGeom prst="rightArrow"><a:avLst><a:gd name="adj1" fmla="val 30000"/></a:avLst></a:prstGeom><a:gradFill><a:gsLst><a:gs pos="0"><a:srgbClr val="FF0000"/></a:gs><a:gs pos="100000"><a:srgbClr val="00FF00"/></a:gs></a:gsLst></a:gradFill><a:ln w="19050"><a:solidFill><a:srgbClr val="112233"/></a:solidFill><a:prstDash val="dash"/></a:ln></xdr:spPr><xdr:style><a:lnRef idx="2"><a:schemeClr val="accent1"/></a:lnRef><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"><a:schemeClr val="accent1"/></a:effectRef><a:fontRef idx="minor"/></xdr:style><xdr:txBody><a:bodyPr lIns="0" anchor="ctr"/><a:lstStyle/><a:p><a:r><a:rPr sz="1200" b="1"/><a:t>To </a:t></a:r><a:r><a:rPr sz="900"/><a:t>notes</a:t></a:r></a:p></xdr:txBody></xdr:sp>"#;
const JOIN: &str = r#"<xdr:cxnSp macro=""><xdr:nvCxnSpPr><xdr:cNvPr id="9" name="Join"/><xdr:cNvCxnSpPr><a:stCxn id="7" idx="1"/><a:endCxn id="8" idx="0"/></xdr:cNvCxnSpPr></xdr:nvCxnSpPr><xdr:spPr><a:xfrm flipV="1"><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></a:xfrm><a:prstGeom prst="curvedConnector3"><a:avLst/></a:prstGeom></xdr:spPr></xdr:cxnSp>"#;
const PICTURE: &str = r#"<xdr:pic><xdr:nvPicPr><xdr:cNvPr id="8" name="Logo" descr="A logo"><a:hlinkClick r:id="rId2"/></xdr:cNvPr><xdr:cNvPicPr/></xdr:nvPicPr><xdr:blipFill><a:blip r:embed="rId3"><a:lum bright="20000"/></a:blip><a:srcRect l="10000" r="25000"/><a:stretch><a:fillRect/></a:stretch></xdr:blipFill><xdr:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></a:xfrm><a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom></xdr:spPr></xdr:pic>"#;

fn anchored(object: &str) -> String {
    format!(
        r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>1</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>3</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>4</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to>{object}<xdr:clientData fPrintsWithSheet="0"/></xdr:twoCellAnchor>"#
    )
}

fn open(objects: &[&str]) -> Workbook {
    let drawing = format!("{HEAD}{}</xdr:wsDr>", objects.iter().map(|o| anchored(o)).collect::<String>());
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = [("rId1", "hyperlink", "#Notes!A1"), ("rId2", "hyperlink", "https://example.org/"), ("rId3", "image", "../media/image1.png")];
    read_xlsx(&package(&format!("{kind}/officeDocument"), &drawing, &rels)).unwrap().0
}

/// The drawing part and its relationships after a save.
fn saved(wb: &Workbook) -> (String, String) {
    let bytes = write_xlsx(wb).unwrap();
    let mut p = Package::open(&bytes).unwrap();
    let mut part = |name: &str| String::from_utf8(p.read(name).unwrap().unwrap_or_default()).unwrap();
    (part("xl/drawings/drawing1.xml"), part("xl/drawings/_rels/drawing1.xml.rels"))
}

fn has(xml: &str, pieces: &[&str]) {
    for piece in pieces {
        assert!(xml.contains(piece), "{piece} not in {xml}");
    }
}

#[test]
fn untouched_objects_are_saved_as_they_were() {
    let wb = open(&[ARROW, PICTURE, JOIN]);
    let (xml, rels) = saved(&wb);
    has(
        &xml,
        &["rightArrow", "val 30000", "flipH=\"1\"", "gradFill", "prstDash", "xdr:style", "sz=\"900\"", "descr=\"Go on\"", "fPrintsWithSheet=\"0\""],
    );
    has(&xml, &["srcRect l=\"10000\"", "a:lum bright", "prst=\"ellipse\"", "curvedConnector3", "flipV=\"1\""]);
    // The connector still joins the same shapes.
    has(&xml, &["id=\"7\" name=\"Next\"", "id=\"8\" name=\"Logo\"", "stCxn id=\"7\"", "endCxn id=\"8\""]);
    has(&rels, &["Target=\"#Notes!A1\"", "Target=\"https://example.org/\"", "TargetMode=\"External\""]);
    // The cell a shape shows can move: its text stays as text.
    assert!(!xml.contains("Data!$A$1"));
    assert_eq!(write_xlsx(&read_xlsx(&write_xlsx(&wb).unwrap()).unwrap().0).unwrap(), write_xlsx(&wb).unwrap(), "stable");
}

#[test]
fn a_change_leaves_the_rest_of_the_object() {
    let mut wb = open(&[ARROW, PICTURE]);
    let sheet = wb.sheet_mut(0).unwrap();
    let shape = &mut sheet.shapes[0];
    assert_eq!(shape.text, "To notes");
    shape.fill = Color::Rgb(0x0000FF);
    shape.format.line_width_pt = Some(3.0);
    shape.anchor.width = 200.0;
    shape.rotation = 90.0;
    sheet.images[0].alt = "Our logo".into();
    let (xml, _) = saved(&wb);
    has(
        &xml,
        &["rightArrow", "<a:solidFill><a:srgbClr val=\"0000FF\"/></a:solidFill><a:ln w=\"38100\">", "val=\"112233\"", "prstDash", "sz=\"900\""],
    );
    has(&xml, &["cx=\"1905000\"", "rot=\"5400000\"", "flipH=\"1\"", "descr=\"Our logo\"", "srcRect"]);
    assert!(!xml.contains("gradFill"));

    let shape = &mut wb.sheet_mut(0).unwrap().shapes[0];
    shape.text = "Back".into();
    shape.line = Color::Rgb(0x445566);
    let (xml, _) = saved(&wb);
    has(&xml, &["rightArrow", "<a:t>Back</a:t>", "lIns=\"0\"", "val=\"445566\"", "prstDash", "b=\"1\""]);
    assert!(!xml.contains("notes</a:t>") && !xml.contains("112233"));

    let shape = &mut wb.sheet_mut(0).unwrap().shapes[0];
    (shape.format.no_line, shape.format.no_fill, shape.fill) = (true, true, Color::Auto);
    let (xml, _) = saved(&wb);
    has(&xml, &["</a:prstGeom><a:noFill/><a:ln", "<a:noFill/><a:prstDash"]);

    // Another figure or another picture is not the one of the file.
    let sheet = wb.sheet_mut(0).unwrap();
    sheet.shapes[0].kind = ShapeKind::Ellipse;
    sheet.images[0].data = std::sync::Arc::new(b"\x89PNG\r\n\x1a\n other".to_vec());
    let (xml, _) = saved(&wb);
    assert!(!xml.contains("rightArrow") && !xml.contains("srcRect"));
}

#[test]
fn a_copy_has_the_figure_and_an_id_of_its_own() {
    let mut wb = open(&[ARROW, JOIN]);
    let shapes = &mut wb.sheet_mut(0).unwrap().shapes;
    let mut copy = shapes[0].clone();
    copy.id = 90;
    shapes.push(copy);
    let (xml, _) = saved(&wb);
    assert_eq!(xml.matches("rightArrow").count(), 2);
    let ids: Vec<&str> = xml.split("<xdr:cNvPr id=\"").skip(1).filter_map(|x| x.split('"').next()).collect();
    assert_eq!(ids, ["7", "9", "2"]);
}

#[test]
fn hidden_objects_stay_hidden_and_controls_are_not_shapes() {
    let secret = ARROW.replace("name=\"Next\"", "name=\"Secret\" hidden=\"1\"");
    let control = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" Requires="a14">ANCHOR</mc:Choice><mc:Fallback/></mc:AlternateContent>"#;
    let shape = r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="1026" name="Drop Down 1" hidden="1"><a:extLst><a:ext uri="{63B3BB69-23CF-44E3-9099-C40C66FF867C}"><a14:compatExt spid="_x0000_s1026"/></a:ext></a:extLst></xdr:cNvPr><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></xdr:spPr></xdr:sp>"#;
    let drawing = format!("{HEAD}{}{}</xdr:wsDr>", anchored(&secret), control.replace("ANCHOR", &anchored(shape)));
    let bytes = with_parts(
        &package("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument", HEAD, &[("rId1", "hyperlink", "#Notes!A1")]),
        &[("xl/drawings/drawing1.xml", drawing)],
    );
    let (wb, warnings) = read_xlsx(&bytes).unwrap();
    assert!(wb.sheet(0).unwrap().shapes.is_empty());
    assert_eq!(warnings.warnings, ["no styles part"]);
    let (xml, _) = saved(&wb);
    has(&xml, &["name=\"Secret\" hidden=\"1\"", "gradFill"]);
    assert!(!xml.contains("Drop Down"));
}

/// Some programs name the pictures without a known extension.
#[test]
fn a_picture_with_an_unknown_extension_is_known_by_what_it_holds() {
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
    let drawing = format!("{HEAD}{}</xdr:wsDr>", anchored(PICTURE));
    let rels = [("rId2", "hyperlink", "https://example.org/"), ("rId3", "image", "../media/image1.tmp")];
    let bytes = with_parts(&package(kind, &drawing, &rels), &[("xl/media/image1.tmp", "GIF89a picture".to_string())]);
    let (wb, _) = read_xlsx(&bytes).unwrap();
    assert_eq!(wb.sheet(0).unwrap().images[0].mime, "image/gif");
}

#[test]
fn a_shape_takes_from_its_style_what_it_does_not_say() {
    let styled = |fill: &str, text: &str| {
        format!(
            r#"<xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="2" name="Box"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{fill}</xdr:spPr><xdr:style><a:lnRef idx="0"/><a:fillRef idx="1"><a:schemeClr val="accent1"/></a:fillRef><a:effectRef idx="0"/><a:fontRef idx="minor"><a:schemeClr val="lt1"/></a:fontRef></xdr:style><xdr:txBody><a:bodyPr/><a:p><a:r><a:rPr>{text}</a:rPr><a:t>Hi</a:t></a:r></a:p></xdr:txBody></xdr:sp>"#
        )
    };
    let red = r#"<a:solidFill><a:srgbClr val="FF0000"/></a:solidFill>"#;
    let wb =
        open(&[&styled("", ""), &styled(red, red), &styled("<a:noFill/>", ""), &styled("", "").replace("fillRef idx=\"1\"", "fillRef idx=\"0\"")]);
    let shapes = &wb.sheet(0).unwrap().shapes;
    let read: Vec<_> = shapes.iter().map(|s| (s.fill, s.format.text_color)).collect();
    let (white, red) = (Some(Color::Theme(0, 0)), Color::Rgb(0xFF0000));
    assert_eq!(read, [(Color::Theme(4, 0), white), (red, Some(red)), (Color::Auto, white), (Color::Auto, white)]);
    let (xml, _) = saved(&wb);
    assert_eq!(xml.matches("solidFill>").count(), 4, "{xml}");
}

#[test]
fn a_figure_is_drawn_as_the_file_has_it() {
    use crate::{FigureGradientShape, FigurePaint, Segment, figure};
    let mut wb = open(&[ARROW, JOIN]);
    let shape = &mut wb.sheet_mut(0).unwrap().shapes[0];
    let (w, h) = (shape.anchor.width, shape.anchor.height);
    let made = figure(shape).unwrap();
    // Its tip is on the left, as it is flipped.
    let path = &made.parts[0].path;
    assert!(path.contains(&Segment::Line([0.0, h / 2.0])), "{path:?}");
    assert_eq!((made.parts.len(), path.len(), made.parts[0].paint), (1, 8, FigurePaint::Fill(0.0)));
    // Dashes are as long as the outline, of 1.5 points, is wide.
    assert_eq!(made.dash, [8.0, 6.0]);
    let gradient = made.gradient.clone().unwrap();
    assert_eq!(gradient.stops, [(0.0, Color::Rgb(0xFF0000), 1.0), (1.0, Color::Rgb(0x00FF00), 1.0)]);
    assert!(matches!(gradient.shape, FigureGradientShape::Linear { .. }));

    // On its side, the anchor has the cells it covers once turned.
    let turned =
        ARROW.replace("<a:xfrm flipH=\"1\">", "<a:xfrm rot=\"5400000\">").replace("cx=\"1219200\" cy=\"381000\"", "cx=\"762000\" cy=\"1219200\"");
    let wide = open(&[&turned]);
    let shape_wide = &wide.sheet(0).unwrap().shapes[0];
    let path = figure(shape_wide).unwrap().parts[0].path.clone();
    let furthest = path.iter().filter_map(|s| if let Segment::Line(p) = s { Some(p[0]) } else { None }).fold(0.0, f32::max);
    assert!((furthest - (w + h) / 2.0).abs() < 0.01, "{furthest} {w} {h}");

    // Another size, fill or figure.
    shape.anchor.width = 300.0;
    shape.fill = Color::Rgb(1);
    let made = figure(shape).unwrap();
    assert!(made.gradient.is_none() && made.text[0] + made.text[2] <= 300.0);
    shape.kind = ShapeKind::Ellipse;
    assert!(figure(shape).is_none());

    let line = JOIN.replace("<a:avLst/></a:prstGeom>", "<a:avLst/></a:prstGeom><a:ln w=\"12700\"><a:tailEnd type=\"triangle\"/></a:ln>");
    let line = open(&[&line]);
    let made = figure(&line.sheet(0).unwrap().shapes[0]).unwrap();
    assert_eq!(made.parts.iter().map(|p| p.paint).collect::<Vec<_>>(), [FigurePaint::None, FigurePaint::Line]);
    // From the bottom left to the top right.
    assert_eq!(made.parts[0].path[0], Segment::Move([0.0, h]));
    assert_eq!(made.parts[1].path[0], Segment::Move([w, 0.0]));
}

#[test]
fn a_picture_is_shown_cropped_and_turned() {
    use crate::picture_frame;
    let turned =
        PICTURE.replace("<a:xfrm>", "<a:xfrm rot=\"1800000\" flipH=\"1\">").replace("<a:lum bright=\"20000\"/>", "<a:alphaModFix amt=\"40000\"/>");
    let whole = PICTURE.replace("<a:srcRect l=\"10000\" r=\"25000\"/>", "");
    let mut wb = open(&[PICTURE, &turned, &whole]);
    let images = &mut wb.sheet_mut(0).unwrap().images;
    let frame = picture_frame(&images[0]).unwrap();
    assert_eq!((frame.shown, frame.rotation, frame.alpha), ([0.1, 0.0, 0.75, 1.0], 0.0, 1.0));
    let frame = picture_frame(&images[1]).unwrap();
    assert_eq!((frame.rotation, frame.flip_h, frame.flip_v, frame.alpha), (30.0, true, false, 0.4));
    assert!(picture_frame(&images[2]).is_none());
    images[0].data = std::sync::Arc::new(vec![1, 2, 3]);
    assert!(picture_frame(&images[0]).is_none());
}

/// An EMF of 100 by 50 pixels with a rectangle and, if `text`, a word.
fn emf(text: bool) -> Vec<u8> {
    let words = |v: &[i32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let mut records = vec![words(&[43, 24, 10, 10, 60, 40])];
    if text {
        // EMR_EXTTEXTOUTW with "Hi" after its 76 bytes.
        let mut r = words(&[84, 80, 0, 0, 99, 49, 1, 0, 0, 5, 6, 2, 76, 0, 0, 0, 0, 0, 0]);
        r.extend([b'H', 0, b'i', 0]);
        records.push(r);
    }
    records.push(words(&[14, 20, 0, 16, 20]));
    let bytes = 88 + records.iter().map(Vec::len).sum::<usize>() as i32;
    // The frame is in hundredths of a millimetre: a device of 1000 pixels is 1000 mm wide.
    let mut out =
        words(&[1, 88, 0, 0, 99, 49, 0, 0, 10000, 5000, 0x464D_4520, 0x10000, bytes, records.len() as i32 + 1, 1, 0, 0, 0, 1000, 1000, 1000, 1000]);
    out.extend(records.concat());
    out
}

#[test]
fn an_emf_picture_is_read_as_a_drawing() {
    use crate::{MetafileShape, metafile};
    let mut wb = open(&[PICTURE]);
    let image = &mut wb.sheet_mut(0).unwrap().images[0];
    assert!(metafile(image).is_none(), "a PNG");
    image.data = std::sync::Arc::new(emf(true));
    let drawing = metafile(image).unwrap();
    let [shape, text] = drawing.items.as_slice() else { panic!("{drawing:?}") };
    let MetafileShape::Path { path, .. } = &shape.shape else { panic!("{shape:?}") };
    assert!(path.len() >= 5, "{path:?}");
    let MetafileShape::Text(text) = &text.shape else { panic!("{text:?}") };
    assert_eq!((text.text.as_str(), text.align, text.valign), ("Hi", 0.0, Some(0.0)));
    assert!(std::rc::Rc::ptr_eq(&drawing, &metafile(image).unwrap()));
    image.data = std::sync::Arc::new(emf(false)[..100].to_vec());
    assert!(metafile(image).is_none(), "cut short");
}

/// A diagram (SmartArt) is kept with its parts, and shown as its drawing part says.
#[test]
fn diagrams_are_kept_and_shown() {
    let frame = r#"<xdr:graphicFrame macro=""><xdr:nvGraphicFramePr><xdr:cNvPr id="2" name="Diagram 1"/><xdr:cNvGraphicFramePr/></xdr:nvGraphicFramePr><xdr:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/></xdr:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" r:dm="rId1" r:lo="rId2" r:qs="rId3" r:cs="rId4"/></a:graphicData></a:graphic></xdr:graphicFrame>"#;
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = [
        ("rId1", "diagramData", "../diagrams/data1.xml"),
        ("rId2", "diagramLayout", "../diagrams/layout1.xml"),
        ("rId3", "diagramQuickStyle", "../diagrams/quickStyle1.xml"),
        ("rId4", "diagramColors", "../diagrams/colors1.xml"),
        ("rId7", "diagramDrawing", "../diagrams/drawing1.xml"),
        ("rId8", "image", "../media/image1.png"),
    ];
    let drawing =
        format!("{HEAD}{}{}</xdr:wsDr>", anchored(&PICTURE.replace("rId3", "rId8").replace(r#"<a:hlinkClick r:id="rId2"/>"#, "")), anchored(frame));
    let part = |name: &str, body: &str| {
        (
            format!("xl/diagrams/{name}1.xml"),
            format!(r#"<dgm:{name} xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram">{body}</dgm:{name}>"#),
        )
    };
    let dsp = "http://schemas.microsoft.com/office/drawing/2008/diagram";
    let look = format!(
        r#"<dsp:drawing xmlns:dsp="{dsp}" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><dsp:spTree><dsp:nvGrpSpPr><dsp:cNvPr id="0" name=""/><dsp:cNvGrpSpPr/></dsp:nvGrpSpPr><dsp:grpSpPr/><dsp:sp modelId="{{A}}"><dsp:nvSpPr><dsp:cNvPr id="0" name=""/><dsp:cNvSpPr/></dsp:nvSpPr><dsp:spPr><a:xfrm><a:off x="95250" y="19050"/><a:ext cx="952500" cy="190500"/></a:xfrm><a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="4472C4"/></a:solidFill></dsp:spPr><dsp:txBody><a:bodyPr/><a:p><a:r><a:t>Head</a:t></a:r></a:p></dsp:txBody></dsp:sp></dsp:spTree></dsp:drawing>"#
    );
    let data = format!(
        r#"<dgm:extLst><a:ext xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" uri="x"><dsp:dataModelExt xmlns:dsp="{dsp}" relId="rId7" minVer="y"/></a:ext></dgm:extLst>"#
    );
    let mut parts = vec![part("data", &data), part("layout", ""), part("quickStyle", ""), part("colors", "")];
    parts.push(("xl/diagrams/drawing1.xml".into(), look));
    let more: Vec<(&str, String)> = parts.iter().map(|(n, x)| (n.as_str(), x.clone())).collect();
    let bytes = with_parts(&package(&format!("{kind}/officeDocument"), &drawing, &rels), &more);
    let shown = |bytes: &[u8]| {
        let (wb, rep) = read_xlsx(bytes).unwrap();
        assert!(!rep.warnings.iter().any(|w| w.contains("skipped")), "{:?}", rep.warnings);
        let [object] = wb.sheet(0).unwrap().kept_objects.as_slice() else { panic!("one diagram") };
        let [GroupPart::Shape(shape)] = object.parts.as_slice() else { panic!("{:?}", object.parts) };
        assert_eq!((shape.kind, shape.text.as_str(), shape.fill), (ShapeKind::RoundedRectangle, "Head", Color::Rgb(0x4472C4)));
        let (a, at) = (&shape.anchor, &object.anchor);
        assert_eq!((a.dx - at.dx, a.dy - at.dy, a.width, a.height), (10.0, 2.0, 100.0, 20.0));
        wb
    };
    let saved = write_xlsx(&shown(&bytes)).unwrap();
    shown(&write_xlsx(&shown(&saved)).unwrap());
}

/// A picture of the camera tool: the drawing has it only for newer versions, with the cells it
/// shows, and the sheet's VML drawing has it for the others.
#[test]
fn a_camera_picture_still_shows_its_cells() {
    let kind = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ext = r#"<xdr:cNvPicPr><a:extLst><a:ext uri="{84589F7E-364E-4C9E-8A38-B11213B215E9}"><a14:cameraTool cellRange="$A$1:$A$2" spid="_x0000_s1030"/></a:ext></a:extLst></xdr:cNvPicPr>"#;
    let camera = anchored(&PICTURE.replace("<xdr:cNvPicPr/>", ext));
    let drawing = format!(
        r#"{HEAD}<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" Requires="a14">{camera}</mc:Choice><mc:Fallback/></mc:AlternateContent></xdr:wsDr>"#
    );
    let rels = [("rId2", "hyperlink", "https://example.org/"), ("rId3", "image", "../media/image1.png")];
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="{kind}"><sheetData><row r="1"><c r="A1"><v>4</v></c></row></sheetData><drawing r:id="rId1"/><legacyDrawing r:id="rId2"/></worksheet>"#
    );
    let sheet_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{kind}/drawing" Target="../drawings/drawing1.xml"/><Relationship Id="rId2" Type="{kind}/vmlDrawing" Target="../drawings/vmlDrawing1.vml"/></Relationships>"#
    );
    let vml = r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel"><v:shape id="_x0000_s1030" type="#_x0000_t75"><x:ClientData ObjectType="Pict"><x:FmlaPict>$A$1:$A$2</x:FmlaPict><x:Camera/></x:ClientData></v:shape></xml>"##;
    let more =
        [("xl/worksheets/sheet1.xml", sheet), ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels), ("xl/drawings/vmlDrawing1.vml", vml.to_string())];
    let mut bytes = with_parts(&package(&format!("{kind}/officeDocument"), &drawing, &rels), &more);
    for _ in 0..2 {
        let (wb, _) = read_xlsx(&bytes).unwrap();
        let sheet = wb.sheet(0).unwrap();
        assert_eq!((sheet.images.len(), sheet.kept_objects.len()), (1, 0));
        bytes = write_xlsx(&wb).unwrap();
        let mut p = Package::open(&bytes).unwrap();
        let mut all = |end: &str| -> String {
            let names = p.names().into_iter().filter(|n| n.ends_with(end)).collect::<Vec<_>>();
            names.iter().map(|n| String::from_utf8(p.read(n).unwrap().unwrap()).unwrap()).collect()
        };
        let drawing = all("drawings/drawing1.xml");
        has(&drawing, &["<mc:Choice Requires=\"a14\"><xdr:twoCellAnchor", "cameraTool cellRange=\"$A$1:$A$2\"", "xmlns:a14="]);
        assert_eq!(drawing.matches("<xdr:pic>").count(), 1);
        has(&all(".vml"), &["<x:FmlaPict>$A$1:$A$2</x:FmlaPict>", "<x:Camera/>"]);
        has(&all("sheet1.xml"), &["<legacyDrawing "]);
    }
}
