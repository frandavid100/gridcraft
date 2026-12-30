//! The fonts installed in the system, embedded as subsets, for text in the font its document names.
//!
//! Off until [`use_installed_fonts`] turns it on: without it, and for a character no installed font
//! has, text is set in the standard fonts as before.

use crate::arabic::embedding_allowed;
use crate::{Error, Family, Font, n};
use fontdb::{Database, Query, Source, Stretch, Style, Weight};
use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider, Tag};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError, RwLock};

/// Largest font file read.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Most faces one process loads.
const MAX_FACES: usize = 400;
/// How far a slanted face with no italic of its own leans.
const SLANT: f32 = 0.212_556_56;
/// Line width that emboldens a face with no bold of its own, in 1/1000 em.
const EMBOLDEN: f32 = 28.0;

static ON: AtomicBool = AtomicBool::new(false);

/// Whether documents are written as for a reader: in the installed fonts and compressed.
pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Sets text in the installed fonts from now on ([`Font::named`]) and compresses the documents, or
/// goes back to the standard fonts and plain streams.
pub fn use_installed_fonts(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// An installed face loaded in this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FaceId(u16);

impl FaceId {
    pub(crate) fn number(self) -> u16 {
        self.0
    }
}

/// Fonts with the same letter widths as the ones documents name, and the closest there is to some
/// that have none.
const SAME_WIDTHS: [(&str, &[&str]); 21] = [
    ("calibri", &["Carlito"]),
    ("calibri light", &["Carlito"]),
    ("aptos", &["Carlito"]),
    ("aptos narrow", &["Carlito"]),
    ("aptos display", &["Carlito"]),
    ("cambria", &["Caladea"]),
    ("arial", &["Liberation Sans", "Arimo", "Nimbus Sans"]),
    ("helvetica", &["Liberation Sans", "Arimo", "Nimbus Sans"]),
    ("helvetica neue", &["Liberation Sans", "Arimo", "Nimbus Sans"]),
    ("arial unicode ms", &["Liberation Sans", "Arimo", "Nimbus Sans"]),
    ("arial narrow", &["Liberation Sans Narrow", "Nimbus Sans Narrow"]),
    ("times new roman", &["Liberation Serif", "Tinos", "Nimbus Roman"]),
    ("times", &["Liberation Serif", "Tinos", "Nimbus Roman"]),
    ("courier new", &["Liberation Mono", "Cousine", "Nimbus Mono PS"]),
    ("courier", &["Liberation Mono", "Cousine", "Nimbus Mono PS"]),
    ("georgia", &["Gelasio"]),
    ("verdana", &["DejaVu Sans"]),
    ("tahoma", &["DejaVu Sans Condensed"]),
    ("segoe ui", &["Selawik", "Open Sans", "Noto Sans"]),
    ("palatino linotype", &["P052", "TeX Gyre Pagella"]),
    ("century gothic", &["URW Gothic"]),
];
const SANS: [&str; 7] = ["Liberation Sans", "Arimo", "Carlito", "Adwaita Sans", "Noto Sans", "Cantarell", "DejaVu Sans"];
const SERIF: [&str; 5] = ["Liberation Serif", "Tinos", "Noto Serif", "Caladea", "DejaVu Serif"];
const MONO: [&str; 5] = ["Liberation Mono", "Cousine", "Adwaita Mono", "Noto Sans Mono", "DejaVu Sans Mono"];
/// Where a character the text's own font lacks is looked for first.
const OTHERS: [&str; 6] = ["DejaVu Sans", "Noto Sans", "Adwaita Sans", "Noto Sans Symbols", "Noto Sans Symbols2", "Noto Sans CJK SC"];

struct Face {
    bytes: &'static [u8],
    index: u32,
    /// The weight asked of a variable face.
    weight: Option<f32>,
    synthetic_bold: bool,
    synthetic_italic: bool,
    /// The standard font of the same kind.
    standard: Font,
    bold: bool,
    name: String,
    placed: Mutex<HashMap<char, Placed>>,
}

/// How a character of text in an installed font is set.
#[derive(Clone, Copy)]
pub(crate) enum Placed {
    /// Takes no room and leaves no mark (a joiner, a direction mark).
    Nothing,
    Glyph {
        face: FaceId,
        glyph: u16,
        /// Advance in 1/1000 em.
        width: u16,
    },
    /// No installed font has it: it goes in the standard font.
    Standard,
}

fn faces() -> &'static RwLock<Vec<&'static Face>> {
    static FACES: RwLock<Vec<&'static Face>> = RwLock::new(Vec::new());
    &FACES
}

fn get(id: FaceId) -> Option<&'static Face> {
    faces().read().unwrap_or_else(PoisonError::into_inner).get(usize::from(id.0)).copied()
}

fn database() -> &'static Database {
    static FONTS: OnceLock<Database> = OnceLock::new();
    FONTS.get_or_init(|| {
        #[allow(unused_mut)]
        let mut db = Database::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            db.load_system_fonts();
            // What a Flatpak sees of the system's fonts, and the ones it brings.
            for dir in ["/run/host/fonts", "/run/host/user-fonts", "/app/share/fonts"] {
                db.load_fonts_dir(dir);
            }
        }
        db
    })
}

/// The face of `family` (or one that stands in for it) for a weight and slant.
pub(crate) fn named(family: &str, bold: bool, italic: bool) -> Option<Font> {
    static KNOWN: Mutex<BTreeMap<(String, bool, bool), Option<FaceId>>> = Mutex::new(BTreeMap::new());
    if !on() {
        return None;
    }
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (family.to_string(), bold, italic);
    if let Some(id) = known.get(&key) {
        return id.map(Font::Installed);
    }
    let kind = Font::family_for(family);
    let same = SAME_WIDTHS.iter().find(|(name, _)| name.eq_ignore_ascii_case(family.trim())).map_or(&[][..], |(_, names)| names);
    let last: &[&str] = match kind {
        Family::Sans => &SANS,
        Family::Serif => &SERIF,
        Family::Mono => &MONO,
    };
    let standard = Font::styled(kind, bold, italic);
    let id =
        std::iter::once(family.trim()).chain(same.iter().copied()).chain(last.iter().copied()).find_map(|name| load(name, bold, italic, standard));
    known.insert(key, id);
    id.map(Font::Installed)
}

fn load(name: &str, bold: bool, italic: bool, standard: Font) -> Option<FaceId> {
    let db = database();
    let id = db.query(&Query {
        families: &[fontdb::Family::Name(name)],
        weight: if bold { Weight::BOLD } else { Weight::NORMAL },
        stretch: Stretch::Normal,
        style: if italic { Style::Italic } else { Style::Normal },
    })?;
    add(db, id, bold, italic, standard)
}

fn add(db: &Database, id: fontdb::ID, bold: bool, italic: bool, standard: Font) -> Option<FaceId> {
    let info = db.face(id)?;
    let bytes = file_bytes(&info.source)?;
    let font = FontRef::from_index(bytes, info.index).ok()?;
    let has_weights = font.axes().iter().any(|axis| axis.tag() == Tag::new(b"wght"));
    let face = Face {
        bytes,
        index: info.index,
        weight: has_weights.then_some(if bold { 700.0 } else { 400.0 }),
        synthetic_bold: bold && !has_weights && info.weight.0 < 600,
        synthetic_italic: italic && info.style == Style::Normal,
        standard,
        bold,
        name: {
            let own = info.post_script_name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-');
            own.chain(if bold && info.weight.0 < 600 { "Bold" } else { "" }.chars()).collect()
        },
        placed: Mutex::default(),
    };
    // A face that can't be embedded is as good as missing.
    if !embedding_allowed(bytes, info.index) || !has_outlines(&font) || face.subset(&subsetter::GlyphRemapper::new()).is_err() {
        return None;
    }
    let mut all = faces().write().unwrap_or_else(PoisonError::into_inner);
    if all.len() >= MAX_FACES {
        return None;
    }
    let new = FaceId(u16::try_from(all.len()).ok()?);
    all.push(Box::leak(Box::new(face)));
    Some(new)
}

fn has_outlines(font: &FontRef<'_>) -> bool {
    [b"glyf", b"CFF ", b"CFF2"].iter().any(|tag| font.table_data(Tag::new(tag)).is_some())
}

/// The bytes of a font file, read once and kept.
fn file_bytes(source: &Source) -> Option<&'static [u8]> {
    static READ: Mutex<BTreeMap<std::path::PathBuf, &'static [u8]>> = Mutex::new(BTreeMap::new());
    let path = match source {
        #[cfg(not(target_arch = "wasm32"))]
        Source::File(path) | Source::SharedFile(path, _) => path,
        Source::Binary(_) => return None,
        #[cfg(target_arch = "wasm32")]
        _ => return None,
    };
    let mut read = READ.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(bytes) = read.get(path) {
        return Some(bytes);
    }
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes: &'static [u8] = Box::leak(std::fs::read(path).ok()?.into_boxed_slice());
    read.insert(path.clone(), bytes);
    Some(bytes)
}

/// The installed face for a character the text's own font lacks.
fn other(c: char, bold: bool) -> Option<FaceId> {
    static KNOWN: Mutex<BTreeMap<(fontdb::ID, bool), Option<FaceId>>> = Mutex::new(BTreeMap::new());
    let db = database();
    let has = |id: fontdb::ID| {
        db.with_face_data(id, |data, index| {
            FontRef::from_index(data, index).is_ok_and(|font| has_outlines(&font) && font.charmap().map(c).is_some_and(|glyph| glyph.to_u32() != 0))
        }) == Some(true)
    };
    let wanted = |info: &fontdb::FaceInfo| info.style == Style::Normal && !info.families.iter().any(|(name, _)| name.contains("Emoji"));
    let first = OTHERS.iter().filter_map(|name| {
        db.query(&Query {
            families: &[fontdb::Family::Name(name)],
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            stretch: Stretch::Normal,
            style: Style::Normal,
        })
    });
    // Then any other, the ones of the text's weight before the rest.
    let near = |info: &&fontdb::FaceInfo| (info.weight.0 >= 600) == bold;
    let rest = db.faces().filter(near).chain(db.faces().filter(|info| !near(info))).filter(|info| wanted(info)).map(|info| info.id);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    first
        .chain(rest)
        .filter(|id| has(*id))
        .take(8)
        .find_map(|id| *known.entry((id, bold)).or_insert_with(|| add(db, id, bold, false, Font::styled(Family::Sans, bold, false))))
}

impl Face {
    fn font(&self) -> Option<FontRef<'static>> {
        FontRef::from_index(self.bytes, self.index).ok()
    }

    /// The glyph of `c` in this face and its advance.
    fn glyph(&self, c: char) -> Option<(u16, u16)> {
        let font = self.font()?;
        let glyph = font.charmap().map(c).filter(|glyph| glyph.to_u32() != 0)?;
        let place = font.axes().location(self.weight.map(|w| ("wght", w)));
        let width = font.glyph_metrics(Size::new(1000.0), LocationRef::from(&place)).advance_width(glyph)?;
        Some((u16::try_from(glyph.to_u32()).ok()?, width.round().clamp(0.0, 10_000.0) as u16))
    }

    fn subset(&self, glyphs: &subsetter::GlyphRemapper) -> Result<Vec<u8>, Error> {
        match self.weight {
            Some(w) => subsetter::subset_with_variations(self.bytes, self.index, &[(subsetter::Tag::new(b"wght"), w)], glyphs),
            None => subsetter::subset(self.bytes, self.index, glyphs),
        }
        .map_err(|e| Error(format!("Cannot embed the font {}: {e}", self.name)))
    }
}

/// Characters that take no room: controls, joiners, direction marks, variation selectors.
fn unseen(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}')
}

pub(crate) fn placed(id: FaceId, c: char) -> Placed {
    let Some(face) = get(id) else { return Placed::Standard };
    if let Some(known) = face.placed.lock().unwrap_or_else(PoisonError::into_inner).get(&c) {
        return *known;
    }
    let own = |c: char| face.glyph(c).map(|(glyph, width)| Placed::Glyph { face: id, glyph, width });
    let found = match c {
        '\t' | '\u{A0}' | '\u{202F}' => own(c).or_else(|| own(' ')),
        '\u{2010}' | '\u{2011}' => own(c).or_else(|| own('-')),
        _ if unseen(c) => Some(Placed::Nothing),
        _ => own(c),
    }
    .or_else(|| {
        let other = other(c, face.bold)?;
        get(other)?.glyph(c).map(|(glyph, width)| Placed::Glyph { face: other, glyph, width })
    })
    .unwrap_or(Placed::Standard);
    face.placed.lock().unwrap_or_else(PoisonError::into_inner).insert(c, found);
    found
}

pub(crate) fn standard(id: FaceId) -> Font {
    get(id).map_or(Font::Helvetica, |face| face.standard)
}

/// How far the letters of a face lean and the line that thickens them (1/1000 em), when the system
/// has no italic or bold of its family.
pub(crate) fn synthetic(id: FaceId) -> (f32, f32) {
    get(id).map_or((0.0, 0.0), |face| (if face.synthetic_italic { SLANT } else { 0.0 }, if face.synthetic_bold { EMBOLDEN } else { 0.0 }))
}

/// The glyphs a document uses of each installed face.
#[derive(Default)]
pub(crate) struct Embedded(BTreeMap<FaceId, Used>);

struct Used {
    glyphs: subsetter::GlyphRemapper,
    /// By their number in the subset, from the one after `.notdef`.
    widths: Vec<(u16, char)>,
}

impl Embedded {
    /// The number of a glyph in the subset of its face.
    pub(crate) fn number(&mut self, face: FaceId, glyph: u16, width: u16, c: char) -> u16 {
        let used = self.0.entry(face).or_insert_with(|| Used { glyphs: subsetter::GlyphRemapper::new(), widths: Vec::new() });
        let number = used.glyphs.remap(glyph);
        if usize::from(number) > used.widths.len() {
            used.widths.push((width, c));
        }
        number
    }

    /// Writes the subsets into `out` and returns their resource entries, for every page.
    pub(crate) fn write_objects(&self, next: &mut u32, out: &mut craft_pdf::classic::Writer) -> Result<String, Error> {
        let mut resources = String::new();
        for (id, used) in &self.0 {
            let (Some(face), Some(font)) = (get(*id), get(*id).and_then(Face::font)) else { continue };
            let subset = face.subset(&used.glyphs)?;
            // A reader takes the bare CFF table of a font with PostScript outlines.
            let made = FontRef::new(&subset).map_err(|e| Error(format!("Cannot embed the font {}: {e}", face.name)))?;
            let cff = made.table_data(Tag::new(b"CFF ")).map(|table| table.as_bytes());
            let [font_id, cid_id, desc_id, file_id, cmap_id] = std::array::from_fn(|i| *next + i as u32);
            *next += 5;
            // Six letters mark a subset.
            let tag: String = (0..6).map(|i| char::from(b'A' + ((u32::from(id.0) / 26u32.pow(i)) % 26) as u8)).collect();
            let name = format!("{tag}+{}", if face.name.is_empty() { "Font" } else { &face.name });
            let _ = write!(resources, "/E{} {font_id} 0 R ", id.0);
            out.object(
                font_id,
                &format!(
                    "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H /DescendantFonts [{cid_id} 0 R] /ToUnicode {cmap_id} 0 R >>"
                ),
            )?;
            let widths: String = used.widths.iter().map(|(w, _)| format!("{w} ")).collect();
            let kind = if cff.is_some() { "/CIDFontType0" } else { "/CIDFontType2 /CIDToGIDMap /Identity" };
            out.object(cid_id, &format!(
                "<< /Type /Font /Subtype {kind} /BaseFont /{name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc_id} 0 R /DW 1000 /W [1 [{widths}]] >>"
            ))?;
            let metrics = font.metrics(Size::new(1000.0), LocationRef::default());
            let b = metrics.bounds.unwrap_or_default();
            let slant = if face.synthetic_italic { -12.0 } else { metrics.italic_angle };
            let file = if cff.is_some() { "FontFile3" } else { "FontFile2" };
            let mono = if metrics.is_monospace { 5 } else { 4 };
            out.object(desc_id, &format!(
                "<< /Type /FontDescriptor /FontName /{name} /Flags {} /FontBBox [{} {} {} {}] /ItalicAngle {} /Ascent {} /Descent {} /CapHeight {} /StemV {} /{file} {file_id} 0 R >>",
                if slant == 0.0 { mono } else { mono + 64 },
                n(b.x_min), n(b.y_min), n(b.x_max), n(b.y_max), n(slant), n(metrics.ascent), n(metrics.descent),
                n(metrics.cap_height.unwrap_or(700.0)),
                if face.bold { 140 } else { 80 }
            ))?;
            let data = cff.unwrap_or(&subset);
            let dict = if cff.is_some() { "/Subtype /CIDFontType0C".to_string() } else { format!("/Length1 {}", data.len()) };
            crate::write_stream(out, file_id, &dict, data)?;
            let mut cmap = String::from(
                "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /GridCraftUnicode def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
            );
            for (batch, chars) in used.widths.chunks(100).enumerate() {
                let _ = writeln!(cmap, "{} beginbfchar", chars.len());
                for (i, (_, c)) in chars.iter().enumerate() {
                    let _ = writeln!(cmap, "<{:04X}> {}", batch * 100 + i + 1, crate::pdf_utf16_string(c.encode_utf8(&mut [0; 4])));
                }
                cmap.push_str("endbfchar\n");
            }
            cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
            crate::write_stream(out, cmap_id, "", cmap.as_bytes())?;
        }
        Ok(resources)
    }
}
