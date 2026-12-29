//! Pictures that are drawings (EMF and WMF), for painters.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use craft_metafile::{HAlign, Item, Picture, Seg, VAlign};
use gridcraft_model::Image;

use super::figure::Segment;

/// The drawing of an EMF or WMF picture. Everything is in units of its own, from the top left
/// corner of a box of `width` by `height`.
#[derive(Clone, Debug, PartialEq)]
pub struct MetafileDrawing {
    pub width: f32,
    pub height: f32,
    /// In the order to paint them.
    pub items: Vec<MetafileItem>,
}

/// A color with its opacity.
type Rgba = [u8; 4];

#[derive(Clone, Debug, PartialEq)]
pub struct MetafileItem {
    /// The rectangle it shows in: left, top, right and bottom.
    pub clip: Option<[f32; 4]>,
    pub shape: MetafileShape,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MetafileShape {
    /// `stroke` has a width of 0 for the thinnest line there is.
    Path {
        path: Vec<Segment>,
        even_odd: bool,
        fill: Option<Rgba>,
        stroke: Option<(Rgba, f32)>,
        dash: Vec<f32>,
    },
    /// Rows of pixels from the top, with their opacity. The transform puts them, taken as a square
    /// of 1 by 1, in the drawing (`x' = a·x + c·y + e`, `y' = b·x + d·y + f`).
    Bitmap {
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
        transform: [f32; 6],
    },
    Text(Box<MetafileText>),
}

/// A line of text at the origin of its transform.
#[derive(Clone, Debug, PartialEq)]
pub struct MetafileText {
    pub transform: [f32; 6],
    pub text: String,
    pub family: String,
    /// Size of the font, and the width the whole text has to take, when the file says.
    pub size: f32,
    pub width: Option<f32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub color: Rgba,
    /// Painted behind the text.
    pub background: Option<Rgba>,
    /// Where the origin is: 0 at the start or top of the text, 0.5 at its middle, 1 at its end or
    /// bottom.
    pub align: f32,
    /// `None` for the baseline.
    pub valign: Option<f32>,
}

/// Most drawings remembered between paints.
const MAX_CACHED: usize = 256;

type Cached = HashMap<*const Vec<u8>, (Weak<Vec<u8>>, Option<Rc<MetafileDrawing>>)>;

thread_local! {
    static DRAWINGS: RefCell<Cached> = RefCell::new(HashMap::new());
}

/// The drawing of `image`, when it is an EMF or WMF one that can be read. Made once for a picture.
pub fn metafile(image: &Image) -> Option<Rc<MetafileDrawing>> {
    DRAWINGS.with(|cache| {
        let key = Arc::as_ptr(&image.data);
        if let Some((alive, made)) = cache.borrow().get(&key)
            && alive.strong_count() > 0
        {
            return made.clone();
        }
        let made = craft_metafile::is_metafile(&image.data).then(|| craft_metafile::parse(&image.data).ok()).flatten();
        let made = made.filter(|p| p.has_size() && !p.items.is_empty()).map(|p| Rc::new(convert(p)));
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED {
            cache.clear();
        }
        cache.insert(key, (Arc::downgrade(&image.data), made.clone()));
        made
    })
}

fn convert(picture: Picture) -> MetafileDrawing {
    let (width, height) = (picture.width, picture.height);
    MetafileDrawing { width, height, items: picture.items.into_iter().filter_map(item).collect() }
}

fn path(segs: &[Seg]) -> Vec<Segment> {
    segs.iter()
        .map(|s| match *s {
            Seg::Move(x, y) => Segment::Move([x, y]),
            Seg::Line(x, y) => Segment::Line([x, y]),
            Seg::Cubic(a, b, c, d, x, y) => Segment::Cubic([a, b], [c, d], [x, y]),
            Seg::Close => Segment::Close,
        })
        .collect()
}

/// The box around the clip region, `None` within when there is none. Nothing for an empty one.
fn clip_of(region: Option<&Vec<[f32; 4]>>) -> Option<Option<[f32; 4]>> {
    let Some(region) = region else { return Some(None) };
    region.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]).map(Some)
}

fn item(item: Item) -> Option<MetafileItem> {
    let coefficients = |t: [f64; 6]| t.map(|v| v as f32);
    let (region, shape) = match item {
        Item::Path { segs, fill, stroke, line, even_odd, region, .. } => {
            (region, MetafileShape::Path { path: path(&segs), even_odd, fill, stroke, dash: line.dash })
        }
        Item::Pattern { segs, even_odd, tile, region, .. } => {
            // As one color: the mean of the pattern.
            let pixels = (tile.rgba.len() / 4).max(1) as u64;
            let sum = tile.rgba.as_chunks::<4>().0.iter().fold([0u64; 4], |sum, p| {
                let a = u64::from(p[3]);
                [sum[0] + u64::from(p[0]) * a, sum[1] + u64::from(p[1]) * a, sum[2] + u64::from(p[2]) * a, sum[3] + a]
            });
            let [r, g, b] = [sum[0], sum[1], sum[2]].map(|v| (v / sum[3].max(1)) as u8);
            let fill = Some([r, g, b, (sum[3] / pixels) as u8]);
            (region, MetafileShape::Path { path: path(&segs), even_odd, fill, stroke: None, dash: vec![] })
        }
        Item::Bitmap { transform, width, height, rgba, region, .. } => {
            let whole = rgba.len() == (width as usize).saturating_mul(height as usize).saturating_mul(4) && !rgba.is_empty();
            whole.then_some(())?;
            (region, MetafileShape::Bitmap { width, height, rgba: Arc::new(rgba), transform: coefficients(transform) })
        }
        Item::Text(t) => {
            // A height above 0 is that of the line, with the room above and below the letters.
            let size = if t.font.height < 0.0 { -t.font.height } else { t.font.height / 1.17 };
            let count = t.text.chars().count();
            let text = MetafileText {
                transform: coefficients(t.transform),
                size: if size > 0.0 { size } else { 12.0 },
                width: (count > 1 && t.dx.len() >= count).then(|| t.dx.iter().take(count).sum()).filter(|w: &f32| *w > 0.0),
                bold: t.font.weight >= 600,
                italic: t.font.italic,
                underline: t.font.underline,
                family: t.font.family,
                color: t.color,
                background: t.background,
                align: match t.h_align {
                    HAlign::Left => 0.0,
                    HAlign::Center => 0.5,
                    HAlign::Right => 1.0,
                },
                valign: match t.v_align {
                    VAlign::Top => Some(0.0),
                    VAlign::Bottom => Some(1.0),
                    VAlign::Baseline => None,
                },
                text: t.text,
            };
            let region = match (t.region, t.clip) {
                (None, clip) => clip.map(|c| vec![c]),
                (region, _) => region,
            };
            (region, MetafileShape::Text(Box::new(text)))
        }
    };
    Some(MetafileItem { clip: clip_of(region.as_ref())?, shape })
}
