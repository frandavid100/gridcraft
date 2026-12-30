//! What is shown of the controls and embedded objects that are kept with a sheet.

use gridcraft_model::{GroupPart, KeptControlKind};

use crate::kept_controls::shown_in;

const VML: &str = r##"<xml xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:x="urn:schemas-microsoft-com:office:excel">
<v:shape id="_x0000_s1025" style="position:absolute" filled="f"><v:textbox><div style='text-align:left'><font face="Tahoma" size="160" color="#FF0000">Agree to
 all</font></div></v:textbox><x:ClientData ObjectType="Checkbox"><x:Anchor>1, 2, 3, 4, 3, 0, 4, 10</x:Anchor><x:Checked>1</x:Checked><x:FmlaLink>$B$7</x:FmlaLink></x:ClientData></v:shape>
<v:shape id="_x0000_s1026"><x:ClientData ObjectType="Drop"><x:Anchor>1, 0, 6, 0, 3, 0, 7, 0</x:Anchor><x:PrintObject>False</x:PrintObject><x:FmlaRange>$A$1:$A$3</x:FmlaRange><x:Sel>2</x:Sel></x:ClientData></v:shape>
<v:shape id="_x0000_s1027" style="visibility:hidden"><v:imagedata o:relid="rId1"/><x:ClientData ObjectType="Pict"><x:Anchor>1, 0, 8, 0, 3, 0, 9, 0</x:Anchor></x:ClientData></v:shape>
<v:shape id="_x0000_s1028"><v:imagedata o:relid="rId1"/><x:ClientData ObjectType="Pict"><x:Anchor>1, 0, 8, 0, 3, 0, 9, 0</x:Anchor></x:ClientData></v:shape>
<v:shape id="_x0000_s1029"><x:ClientData ObjectType="Note"><x:Anchor>1, 0, 8, 0, 3, 0, 9, 0</x:Anchor></x:ClientData></v:shape></xml>"##;

#[test]
fn controls_and_pictures_of_objects_come_from_the_drawing() {
    let ole = r#"<oleObjects xmlns:r="r"><oleObject progId="Paint" shapeId="1027" r:id="rId9"/><oleObject progId="Paint" shapeId="1028" r:id="rId9"/></oleObjects>"#;
    let objects = shown_in(VML, ole, ("xl/media/image1.png", b"\x89PNG\r\n\x1a\n"));
    assert_eq!(objects.len(), 3, "the hidden one and the note are left out");
    assert!(objects.iter().all(|o| o.over));
    let GroupPart::Image(image) = &objects[0].parts[0] else { panic!("not a picture") };
    assert_eq!((image.mime.as_str(), image.anchor.cell.a1()), ("image/png", "B9".to_string()));
    let check = objects[1].control.as_deref().unwrap();
    assert_eq!((check.kind, check.text.as_str(), check.state, check.size), (KeptControlKind::CheckBox, "Agree to all", 1, 8.0));
    assert_eq!(check.link.as_deref(), Some("$B$7"));
    let list = objects[2].control.as_deref().unwrap();
    assert_eq!((list.kind, list.items.as_deref(), list.state, objects[2].print), (KeptControlKind::DropDown, Some("$A$1:$A$3"), 2, false));
}
