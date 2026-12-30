use super::draw::{Block, PdfMeasure, Xf, draw_prims, rgb_of};
use super::text::wrap_lines;
use super::{Anchor, Baseline, CellRef, Font, Page, Point, RangeRef, Rect, ShapeKind, Sheet, TextDirection, Value, Workbook};
use gridcraft_model::{AnchorMode, GroupPart, StackedAt};
use gridcraft_pdf::{PathStep, PathStroke, Rgb};
use gridcraft_xlsx::{FigureGradientShape, FigurePaint, MetafileShape, PictureFrame, Segment};
use std::borrow::Cow;
use std::collections::hash_map::Entry;

/// A decoded picture: RGBA pixels, width, height.
type Decoded = (Vec<u8>, u32, u32);

/// Most bytes of decoded pictures one render memoizes; a picture decoded past it is used once
/// and dropped (and decoded again on the next page that prints it).
const MAX_PIC_CACHE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum PicKey {
    /// A floating picture: sheet index and position in `Sheet::images`.
    Floating(usize, usize),
    /// The same picture, smaller, for its shadow.
    Shadow(usize, usize),
    /// A header or footer picture: sheet index and position in `header_pictures`.
    Header(usize, usize),
    /// A cell picture: sheet index, cell and the thumbnail size it is decoded at.
    Cell(usize, CellRef, u32, u32),
}

/// Decoded pictures reused across the pages (and repeated title rows) that print them, so a
/// picture is decoded once per render instead of once per page (#2389).
#[derive(Default)]
pub(super) struct PicCache {
    map: std::collections::HashMap<PicKey, Option<Decoded>>,
    /// Bytes of pixels in `map`.
    bytes: u64,
    /// Laid-out charts (with their [`chart_cost`](super::chart_cost)) keyed by (sheet, chart),
    /// rendered once however many pages they touch. Only charts that can still be drawn are kept.
    pub(super) charts: std::collections::HashMap<(usize, usize), (Vec<gridcraft_chart::Prim>, usize)>,
    /// Charts too big for what was left of the budget: never drawn, so not rendered again.
    pub(super) rejected_charts: std::collections::HashSet<(usize, usize)>,
    /// Chart cost units emitted so far. Each page a chart touches gets its own copy in the PDF,
    /// so a workbook-controlled anchor over thousands of pages would multiply them without bound.
    pub(super) chart_prims: usize,
}

impl PicCache {
    /// The decoded picture for `key`, running `decode` the first time. A failed decode is
    /// remembered too; a decode that does not fit in the cache is returned without being kept.
    fn get(&mut self, key: PicKey, decode: impl FnOnce() -> Option<Decoded>) -> Option<Cow<'_, Decoded>> {
        let slot = match self.map.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                let decoded = decode();
                let size = decoded.as_ref().map_or(0, |d| d.0.len() as u64);
                if self.bytes.saturating_add(size) > MAX_PIC_CACHE_BYTES {
                    return decoded.map(Cow::Owned);
                }
                self.bytes = self.bytes.saturating_add(size);
                e.insert(decoded)
            }
        };
        slot.as_ref().map(Cow::Borrowed)
    }

    /// The chart's primitives for one more page, or `None` once they no longer fit
    /// [`MAX_CHART_PRIMS`](super::MAX_CHART_PRIMS). `render` runs at most once per chart; a chart
    /// that doesn't fit is dropped at once and remembered, so its vectors are never retained.
    pub(super) fn chart(&mut self, key: (usize, usize), render: impl FnOnce() -> Vec<gridcraft_chart::Prim>) -> Option<&[gridcraft_chart::Prim]> {
        if self.rejected_charts.contains(&key) {
            return None;
        }
        let (prims, cost) = match self.charts.remove(&key) {
            Some(cached) => cached,
            None => {
                let prims = render();
                let cost = super::chart_cost(&prims);
                (prims, cost)
            }
        };
        if self.chart_prims.saturating_add(cost) > super::MAX_CHART_PRIMS {
            self.rejected_charts.insert(key);
            return None;
        }
        self.chart_prims += cost;
        Some(&self.charts.entry(key).or_insert((prims, cost)).0)
    }
}

/// Whether a picture decoded into at most `max_w`×`max_h` pixels can still be kept by the PDF.
/// The document's image room only shrinks while it is built, so a picture refused here would be
/// refused on every later page too and is not decoded at all.
fn fits(room: u64, max_w: u32, max_h: u32) -> bool {
    u64::from(max_w).saturating_mul(u64::from(max_h)).saturating_mul(4) <= room
}

/// Cell pictures fit the current cell (or merged-cell) rectangle without changing aspect ratio.
/// `at` (sheet index and cell) keys the decode in `pics`.
pub(super) fn draw_cell_picture(pg: &mut Page, pics: &mut PicCache, at: (usize, CellRef), data: &[u8], rect: (f32, f32, f32, f32), k: f32) {
    let (x, y, w, h) = rect;
    let pad = 2.0 * k;
    let (w, h) = ((w - 2.0 * pad).max(0.0), (h - 2.0 * pad).max(0.0));
    if w <= 0.0 || h <= 0.0 || data.len() > 16 * 1024 * 1024 {
        return;
    }
    let Some((iw, ih)) = crate::io::image_size(data) else { return };
    if iw == 0 || ih == 0 || iw > 8192 || ih > 8192 || u64::from(iw) * u64::from(ih) > 16_000_000 {
        return;
    }
    let (tw, th) = (((w / 72.0) * 150.0).ceil().clamp(1.0, 4000.0) as u32, ((h / 72.0) * 150.0).ceil().clamp(1.0, 4000.0) as u32);
    let room = pg.image_room();
    let Some(image) = pics.get(PicKey::Cell(at.0, at.1, tw, th), || decode_cell_picture(data, tw, th, room)) else { return };
    let (px, px_w, px_h) = &*image;
    let fit = (w / iw as f32).min(h / ih as f32);
    let (pw, ph) = (iw as f32 * fit, ih as f32 * fit);
    pg.image_rgba(Rect::new(x + pad + (w - pw) / 2.0, y + pad + (h - ph) / 2.0, pw, ph), px, [*px_w, *px_h]);
}

/// Decodes a cell picture to RGBA scaled to fit `tw`×`th` pixels, unless the PDF has no `room`
/// left for it.
fn decode_cell_picture(data: &[u8], tw: u32, th: u32, room: u64) -> Option<Decoded> {
    if !fits(room, tw, th) {
        return None;
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(tw, th).to_rgba8();
    let (pw, ph) = (image.width(), image.height());
    Some((image.into_raw(), pw, ph))
}

/// Sheet pixel rectangle of an anchor.
/// Most source lines printed for an equation that has no layout.
pub(super) const MAX_FALLBACK_LINES: usize = 500;

/// The lines of `text` printed in place of an equation that has no layout: those of its first
/// `MAX_SOURCE_BYTES` (a longer source never lays out, and a file can carry megabytes) that fit a
/// frame `h` points tall at `line_h` points per line (at least the first), and never more than
/// [`MAX_FALLBACK_LINES`]. A single `pg.text` call would print every newline as `?`.
pub(super) fn fallback_lines(text: &str, h: f32, line_h: f32) -> impl Iterator<Item = &str> {
    let text = crate::cmd::equation::source_excerpt(text);
    let fit = h / line_h;
    let n = if fit >= MAX_FALLBACK_LINES as f32 {
        MAX_FALLBACK_LINES
    } else if fit >= 1.0 {
        fit as usize
    } else {
        1
    };
    text.lines().take(n)
}

fn anchor_rect(sh: &Sheet, a: &Anchor) -> (f64, f64, f64, f64) {
    (sh.col_left(a.cell.col) + a.dx as f64, sh.row_top(a.cell.row) + a.dy as f64, a.width.max(0.0) as f64, a.height.max(0.0) as f64)
}

/// Decodes an embedded picture to RGBA, downscaled to at most `max_w`×`max_h` pixels, unless the
/// PDF has no `room` left for it.
fn decode_image(data: &[u8], max_w: u32, max_h: u32, room: u64) -> Option<Decoded> {
    let (w, h) = crate::io::image_size(data)?;
    if w == 0 || h == 0 || w as u64 * h as u64 > 60_000_000 || !fits(room, w.min(max_w.max(1)), h.min(max_h.max(1))) {
        return None;
    }
    let img = image::load_from_memory(data).ok()?;
    let img = if img.width() > max_w.max(1) || img.height() > max_h.max(1) { img.thumbnail(max_w.max(1), max_h.max(1)) } else { img };
    let rgba = img.to_rgba8();
    let (pw, ph) = (rgba.width(), rgba.height());
    Some((rgba.into_raw(), pw, ph))
}

/// Draws charts, pictures, shapes and sparklines overlapping the body block of a page.
/// `pics` memoizes decoded pictures for the whole render (one page at a time draws each
/// picture again, but the decode happens once).
pub(super) fn draw_objects(pg: &mut Page, wb: &Workbook, si: usize, sh: &Sheet, b: &Block, pics: &mut PicCache) {
    let block = b.range();
    let (sx0, sy0) = (sh.col_left(block.start.col), sh.row_top(block.start.row));
    let (sx1, sy1) = (sh.col_left(block.end.col.saturating_add(1)), sh.row_top(block.end.row.saturating_add(1)));
    let (bx, by) = (b.xs.first().copied().unwrap_or(0.0), b.ys.first().copied().unwrap_or(0.0));
    let (bw, bh) = (b.xs.last().copied().unwrap_or(bx) - bx, b.ys.last().copied().unwrap_or(by) - by);
    let visible = |r: (f64, f64, f64, f64)| r.2 > 0.0 && r.3 > 0.0 && r.0 < sx1 && r.0 + r.2 > sx0 && r.1 < sy1 && r.1 + r.3 > sy0;
    let place = |r: (f64, f64, f64, f64)| {
        (b.text_x(bx + ((r.0 - sx0) as f32) * b.kx, r.2 as f32 * b.k), by + ((r.1 - sy0) as f32) * b.k, r.2 as f32 * b.k, r.3 as f32 * b.k)
    };
    pg.save();
    pg.clip_rect(b.text_x(bx, bw), by, bw, bh);
    draw_sparklines(pg, wb, si, sh, b, block);
    // The pictures and charts of groups are remembered after those of the sheet.
    let (mut pictures, mut charts) = (sh.images.len()..usize::MAX, sh.charts.len()..usize::MAX);
    let mut draw = |object: Object| {
        let r = anchor_rect(sh, object.anchor());
        // What is sized with the cells is as much wider on paper as they are.
        let wide = if object.anchor().mode == AnchorMode::MoveAndSize { f64::from(b.kx / b.k) } else { 1.0 };
        // A horizontal or vertical line has no height or no width.
        let thick = |v: f64| if matches!(object, Object::Shape(_)) { v.max(f64::from(r.2 + r.3 > 0.0)) } else { v };
        if visible((r.0, r.1, thick(r.2), thick(r.3))) {
            let r = (r.0, r.1, r.2 * wide, r.3);
            match object {
                Object::Image(i, im) => {
                    draw_picture_shadow(pg, wb, PicKey::Floating(si, i), im, b.k, place(r), pics);
                    draw_image(pg, PicKey::Floating(si, i), im, b.k, place(r), pics);
                }
                Object::Shape(shape) => draw_any_shape(pg, wb, shape, b, place(r)),
                Object::Chart(i, ch) => {
                    let (x, y, _, _) = place(r);
                    // As for pictures, each page gets its own copy of the drawing commands.
                    let family = crate::chart_font(wb, si, ch);
                    let prims = pics.chart((si, i), || crate::chart_prims(wb, si, ch, (r.2 as f32, r.3 as f32), &PdfMeasure(&family)));
                    if let Some(prims) = prims {
                        draw_prims(pg, prims, Xf { ox: x, oy: y, k: b.k }, &family);
                    }
                    // Its own shapes and pictures, which are numbered apart from those of the sheet.
                    for (k, part) in gridcraft_xlsx::chart_shapes(sh, ch).iter().enumerate() {
                        let a = part.anchor();
                        let at = (x + a.dx * b.k, y + a.dy * b.k, a.width * b.k, a.height * b.k);
                        match part {
                            GroupPart::Image(im) => {
                                draw_image(pg, PicKey::Floating(si, (usize::MAX / 2).wrapping_add(i * 5_000 + k)), im, b.k, at, pics)
                            }
                            GroupPart::Shape(shape) => draw_any_shape(pg, wb, shape, b, at),
                            GroupPart::Chart(_) => {}
                        }
                    }
                }
            }
        }
    };
    let mut draw_kept = |o: &gridcraft_model::KeptObject, draw: &mut dyn FnMut(Object)| {
        for part in o.placed() {
            // Each has its number whether it prints or not.
            let object = match part.as_ref() {
                GroupPart::Image(o) => Object::Image(pictures.next().unwrap_or(0), o),
                GroupPart::Shape(o) => Object::Shape(o),
                GroupPart::Chart(o) => Object::Chart(charts.next().unwrap_or(0), o),
            };
            if o.print {
                draw(object);
            }
        }
    };
    for at in sh.stacked() {
        match at {
            StackedAt::Image(i) => sh.images.get(i).into_iter().for_each(|o| draw(Object::Image(i, o))),
            StackedAt::Shape(i) => sh.shapes.get(i).into_iter().for_each(|o| draw(Object::Shape(o))),
            StackedAt::Chart(i) => sh.charts.get(i).into_iter().for_each(|o| draw(Object::Chart(i, o))),
            StackedAt::Kept(i) => sh.kept_objects.get(i).into_iter().for_each(|o| draw_kept(o, &mut draw)),
        }
    }
    for control in sh.controls.iter().filter(|c| c.print) {
        crate::control_look::shapes(control).iter().for_each(|o| draw(Object::Shape(o)));
    }
    sh.kept_objects.iter().filter(|o| o.over).for_each(|o| draw_kept(o, &mut draw));
    pg.restore();
}

/// An object to draw: pictures and charts with the place they are remembered by.
#[derive(Clone, Copy)]
enum Object<'a> {
    Image(usize, &'a gridcraft_model::Image),
    Shape(&'a gridcraft_model::Shape),
    Chart(usize, &'a gridcraft_model::Chart),
}

impl Object<'_> {
    fn anchor(&self) -> &Anchor {
        match self {
            Object::Image(_, o) => &o.anchor,
            Object::Shape(o) => &o.anchor,
            Object::Chart(_, o) => &o.anchor,
        }
    }
}

/// Points of a picture along its longest side that its shadow is made from.
const SHADOW_POINTS: u32 = 300;

fn draw_picture_shadow(
    pg: &mut Page,
    wb: &Workbook,
    key: PicKey,
    im: &gridcraft_model::Image,
    k: f32,
    (x, y, w, h): (f32, f32, f32, f32),
    pics: &mut PicCache,
) {
    // Most have none, which is known without their points.
    if gridcraft_xlsx::picture_shadow(&wb.theme, im, None).is_none() {
        return;
    }
    let room = pg.image_room();
    let PicKey::Floating(sheet, i) = key else { return };
    let points = pics.get(PicKey::Shadow(sheet, i), || decode_image(&im.data, SHADOW_POINTS, SHADOW_POINTS, room));
    let shadow = gridcraft_xlsx::picture_shadow(&wb.theme, im, points.as_deref().map(|(px, pw, ph)| (px.as_slice(), [*pw, *ph])));
    let turn = gridcraft_xlsx::picture_frame(im).map_or(0.0, |f| f.rotation);
    if let Some(shadow) = shadow {
        draw_shadow(pg, wb, &shadow, turn, k, (x, y, w, h));
    }
}

/// The shadow of an object at `rect` that turns by `rotation`.
fn draw_shadow(pg: &mut Page, wb: &Workbook, shadow: &gridcraft_xlsx::ShadowImage, rotation: f32, k: f32, (x, y, w, h): (f32, f32, f32, f32)) {
    let Some([r, g, b]) = rgb_of(shadow.color, wb) else { return };
    let rgba: Vec<u8> = shadow.alpha.iter().flat_map(|a| [r, g, b, *a]).collect();
    let [left, top, width, height] = shadow.place.map(|v| v * k);
    pg.save();
    if rotation != 0.0 {
        pg.turn(Point::new(x + w / 2.0, y + h / 2.0), rotation, false, false);
    }
    pg.image_rgba(Rect::new(x + left, y + top, width, height), &rgba, [shadow.width, shadow.height]);
    pg.restore();
}

pub(super) fn draw_image(pg: &mut Page, key: PicKey, im: &gridcraft_model::Image, k: f32, (x, y, w, h): (f32, f32, f32, f32), pics: &mut PicCache) {
    let frame = gridcraft_xlsx::picture_frame(im);
    pg.save();
    let (x, y, w, h) = match &frame {
        Some(frame) => frame_picture(pg, frame, (x, y, w, h), k),
        None => (x, y, w, h),
    };
    if let Some(drawing) = gridcraft_xlsx::metafile(im) {
        draw_metafile(pg, &drawing, (x, y, w, h));
        pg.restore();
        return;
    }
    // About 150 dpi is plenty for print.
    let (mw, mh) = (((w / 72.0) * 150.0).ceil().clamp(1.0, 4000.0) as u32, ((h / 72.0) * 150.0).ceil().clamp(1.0, 4000.0) as u32);
    let room = pg.image_room();
    if let Some(decoded) = pics.get(key, || decode_image(&im.data, mw, mh, room)) {
        let (px, pw, ph) = &*decoded;
        pg.image_rgba(Rect::new(x, y, w, h), px, [*pw, *ph]);
    }
    pg.restore();
}

/// An EMF or WMF picture, as lines and text.
fn draw_metafile(pg: &mut Page, drawing: &gridcraft_xlsx::MetafileDrawing, (x, y, w, h): (f32, f32, f32, f32)) {
    let (sx, sy) = (w / drawing.width, h / drawing.height);
    pg.clip_rect(x, y, w, h);
    pg.transform([sx, 0.0, 0.0, sy, x, y]);
    // The thinnest line, whatever the scale.
    let thinnest = 0.25 / sx.min(sy).max(1e-4);
    for item in &drawing.items {
        pg.save();
        if let Some([l, t, r, b]) = item.clip {
            pg.clip_rect(l, t, r - l, b - t);
        }
        match &item.shape {
            MetafileShape::Path { path, even_odd, fill, stroke, dash } => {
                let steps: Vec<PathStep> = path.iter().map(|s| path_step(*s, &|p| p)).collect();
                let alpha = fill.or(stroke.map(|s| s.0)).map_or(255, |c| c[3]);
                if alpha < 255 {
                    pg.set_alpha(f32::from(alpha) / 255.0);
                }
                let rgb = |[r, g, b, _]: [u8; 4]| [r, g, b];
                let stroke = stroke.map(|(c, width)| PathStroke { color: rgb(c), width: width.max(thinnest), dash });
                pg.draw_path(&steps, *even_odd, fill.map(rgb), stroke);
            }
            MetafileShape::Bitmap { width, height, rgba, transform } => {
                pg.transform(*transform);
                pg.image_rgba(Rect::new(0.0, 0.0, 1.0, 1.0), rgba, [*width, *height]);
            }
            MetafileShape::Text(text) => draw_metafile_text(pg, text),
        }
        pg.restore();
    }
}

fn draw_metafile_text(pg: &mut Page, t: &gridcraft_xlsx::MetafileText) {
    let font = Font::named(&t.family, t.bold, t.italic);
    let own = gridcraft_pdf::text_width_with_direction(font, t.size, &t.text, TextDirection::Auto);
    let width = t.width.unwrap_or(own);
    pg.transform(t.transform);
    // Narrower or wider letters, so that the text takes the room it had.
    let stretch = if own > 0.0 && width > 0.0 { width / own } else { 1.0 };
    pg.transform([stretch, 0.0, 0.0, 1.0, -width * t.align, 0.0]);
    let (ascent, line) = (t.size * 0.9, t.size * 1.17);
    let baseline = t.valign.map_or(0.0, |v| ascent - line * v);
    let [r, g, b, _] = t.color;
    if let Some([r, g, b, _]) = t.background {
        pg.fill_rect(0.0, baseline - ascent, own, line, [r, g, b]);
    }
    pg.text(0.0, baseline, t.size, font, [r, g, b], &t.text);
    if t.underline {
        pg.fill_rect(0.0, baseline + t.size * 0.1, own, t.size * 0.06, [r, g, b]);
    }
}

fn draw_any_shape(pg: &mut Page, wb: &Workbook, shp: &gridcraft_model::Shape, b: &Block, (x, y, w, h): (f32, f32, f32, f32)) {
    if shp.kind != ShapeKind::Equation {
        draw_shape(pg, wb, shp, b, (x, y, w, h));
        return;
    }
    let ink = rgb_of(shp.line, wb).unwrap_or([0, 0, 0]);
    // A group's equations aren't laid out when the file is opened: their source is shown.
    match shp.math.get(&shp.text) {
        Some(Ok(list)) => crate::cmd::equation::draw_pdf(pg, list, (x, y, w, h), crate::cmd::equation::PADDING * b.k, ink),
        _ => {
            // No layout (the source does not parse, or the file was past the layout
            // budget): the source, one text run per line, as many as the frame holds.
            let line_h = 12.0 * b.scale;
            // A long line stays inside the frame; this clip nests in the block's.
            pg.save();
            pg.clip_rect(x, y, w, h);
            for (i, line) in fallback_lines(&shp.text, h, line_h).enumerate() {
                pg.text(x + 2.0 * b.k, y + line_h * (i + 1) as f32, 10.0 * b.scale, Font::Courier, ink, line);
            }
            pg.restore();
        }
    }
}

fn draw_sparklines(pg: &mut Page, wb: &Workbook, si: usize, sh: &Sheet, b: &Block, block: RangeRef) {
    for sp in &sh.sparklines {
        if !block.contains(sp.cell) {
            continue;
        }
        let vals: Vec<Option<f64>> = match gridcraft_calc::evaluate(wb, si, sp.cell, &sp.source) {
            Value::Array(a) => a.iter().take(10_000).map(Value::as_f64).collect(),
            v => vec![v.as_f64()],
        };
        let color = rgb_of(sp.color, wb).unwrap_or([0x15, 0x60, 0x82]);
        let (x, y, w, h) = b.drawn_rect(RangeRef::cell(sp.cell));
        let (wpx, hpx) = (w / b.k, h / b.k);
        let mut prims = gridcraft_chart::render_sparkline_vector(sp.kind, &vals, [color[0], color[1], color[2], 255], sp.markers, wpx, hpx);
        if sh.right_to_left {
            for prim in &mut prims {
                match prim {
                    gridcraft_chart::Prim::Rect { x, w, .. } => *x = wpx - *x - *w,
                    gridcraft_chart::Prim::Line { pts, .. } => pts.iter_mut().for_each(|p| p[0] = wpx - p[0]),
                    gridcraft_chart::Prim::Circle { cx, .. } => *cx = wpx - *cx,
                    _ => {}
                }
            }
        }
        draw_prims(pg, &prims, Xf { ox: x, oy: y, k: b.k }, &wb.theme.minor_font);
    }
}

/// Prepares the page for a picture as its file crops and turns it. Returns where the whole of the
/// picture goes.
fn frame_picture(pg: &mut Page, frame: &PictureFrame, (x, y, w, h): (f32, f32, f32, f32), k: f32) -> (f32, f32, f32, f32) {
    if frame.alpha < 1.0 {
        pg.set_alpha(frame.alpha);
    }
    if frame.rotation != 0.0 || frame.flip_h || frame.flip_v {
        pg.turn(Point::new(x + w / 2.0, y + h / 2.0), frame.rotation, frame.flip_h, frame.flip_v);
    }
    let [px, py, pw, ph] = frame.place.map(|v| v * k);
    let [l, t, r, b] = frame.shown;
    pg.clip_rect(x + px, y + py, pw, ph);
    let (w, h) = (pw / (r - l), ph / (b - t));
    (x + px - l * w, y + py - t * h, w, h)
}

/// `base` mixed with white (`shade` above 0) or black (below 0).
fn shaded(base: Rgb, shade: f32) -> Rgb {
    let to = if shade > 0.0 { 255.0 } else { 0.0 };
    base.map(|v| (f32::from(v) + (to - f32::from(v)) * shade.abs()).round() as u8)
}

/// Steps a gradient is drawn in.
const GRADIENT_STEPS: usize = 48;

fn path_step(segment: Segment, put: &dyn Fn([f32; 2]) -> [f32; 2]) -> PathStep {
    match segment {
        Segment::Move(p) => PathStep::Move(put(p)),
        Segment::Line(p) => PathStep::Line(put(p)),
        Segment::Cubic(a, b, p) => PathStep::Cubic(put(a), put(b), put(p)),
        Segment::Close => PathStep::Close,
    }
}

/// A shape as its file draws it, without its text.
fn draw_figure(
    pg: &mut Page,
    wb: &Workbook,
    shp: &gridcraft_model::Shape,
    figure: &gridcraft_xlsx::Figure,
    (x, y, w, h): (f32, f32, f32, f32),
    k: f32,
    line: Option<(Rgb, f32)>,
) {
    let put = |p: [f32; 2]| [x + p[0] * k, y + p[1] * k];
    let line_like = figure.parts.iter().all(|p| p.paint == FigurePaint::None || p.paint == FigurePaint::Line);
    // As the lines the model draws: black unless the file has another color.
    let line = line.or_else(|| (line_like && !shp.format.no_line).then_some(([0, 0, 0], k))).filter(|(_, width)| *width > 0.0);
    let dash: Vec<f32> = figure.dash.iter().map(|v| v * k).collect();
    let stroke = line.map(|(color, width)| PathStroke { color, width: width.max(0.25), dash: &dash });
    let fill = rgb_of(shp.fill, wb).filter(|_| !shp.format.no_fill);
    pg.save();
    if shp.rotation.is_finite() && shp.rotation != 0.0 {
        pg.turn(Point::new(x + w / 2.0, y + h / 2.0), shp.rotation, false, false);
    }
    for part in &figure.parts {
        let steps: Vec<PathStep> = part.path.iter().map(|s| path_step(*s, &put)).collect();
        let with_alpha = |pg: &mut Page, alpha: f32, draw: &mut dyn FnMut(&mut Page)| {
            pg.save();
            if alpha < 1.0 {
                pg.set_alpha(alpha);
            }
            draw(pg);
            pg.restore();
        };
        match part.paint {
            FigurePaint::None => {}
            FigurePaint::Line => {
                if let Some((color, _)) = line {
                    with_alpha(pg, figure.line_alpha, &mut |pg| pg.draw_path(&steps, part.even_odd, Some(color), None));
                }
            }
            FigurePaint::Fill(shade) => match &figure.gradient {
                Some(gradient) => {
                    pg.save();
                    pg.clip_path(&steps, part.even_odd);
                    draw_gradient(pg, wb, gradient, shade, &put, (x, y, w, h));
                    pg.restore();
                }
                None => {
                    if let Some(fill) = fill {
                        with_alpha(pg, figure.fill_alpha, &mut |pg| pg.draw_path(&steps, part.even_odd, Some(shaded(fill, shade)), None));
                    }
                }
            },
        }
        if part.stroke && stroke.is_some() {
            with_alpha(pg, figure.line_alpha, &mut |pg| pg.draw_path(&steps, false, None, stroke));
        }
    }
    pg.restore();
}

/// Fills the clip with a gradient, in bands of one color.
fn draw_gradient(
    pg: &mut Page,
    wb: &Workbook,
    gradient: &gridcraft_xlsx::FigureGradient,
    shade: f32,
    put: &dyn Fn([f32; 2]) -> [f32; 2],
    (x, y, w, h): (f32, f32, f32, f32),
) {
    let stops: Vec<(f32, Rgb, f32)> = gradient.stops.iter().filter_map(|(at, color, alpha)| Some((*at, rgb_of(*color, wb)?, *alpha))).collect();
    let (Some(first), Some(last)) = (stops.first().copied(), stops.last().copied()) else { return };
    let mixed = |at: f32| -> Rgb {
        let next = stops.iter().position(|s| s.0 >= at);
        let (a, b) = match next {
            Some(0) => (first, first),
            Some(i) => (stops.get(i - 1).copied().unwrap_or(first), stops.get(i).copied().unwrap_or(last)),
            None => (last, last),
        };
        let part = if b.0 > a.0 { ((at - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
        let mix = |a: f32, b: f32| a + (b - a) * part;
        let [ar, ag, ab] = a.1.map(f32::from);
        let [br, bg, bb] = b.1.map(f32::from);
        shaded([mix(ar, br), mix(ag, bg), mix(ab, bb)].map(|v| v.round() as u8), shade)
    };
    // One opacity for all of it.
    let alpha = stops.iter().map(|s| s.2).sum::<f32>() / stops.len() as f32;
    let through = alpha < 1.0 && matches!(gradient.shape, FigureGradientShape::Linear { .. });
    if through {
        pg.set_alpha(alpha);
    }
    let color_at = |at: f32| {
        let color = mixed(at);
        if through { color } else { shaded(color, 1.0 - alpha) }
    };
    let step = |i: usize| (i as f32 + 0.5) / GRADIENT_STEPS as f32;
    // Each band goes on under the next ones, so that no line shows between two, unless it would
    // show through them.
    match gradient.shape {
        FigureGradientShape::Linear { from, to } => {
            let (from, to) = (put(from), put(to));
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            let far = dx.hypot(dy).max(0.01);
            let reach = (w + h) * 2.0 / far;
            for i in 0..GRADIENT_STEPS {
                let start = if i == 0 { -reach } else { i as f32 / GRADIENT_STEPS as f32 };
                let at = |along: f32, aside: f32| [from[0] + dx * along - dy * aside, from[1] + dy * along + dx * aside];
                let end = if through && i + 1 < GRADIENT_STEPS { (i + 1) as f32 / GRADIENT_STEPS as f32 } else { 1.0 + reach };
                pg.polygon(&[at(start, -reach), at(end, -reach), at(end, reach), at(start, reach)], Some(color_at(step(i))), None);
            }
        }
        FigureGradientShape::Radial { center, radius } => {
            pg.fill_rect(x - w - h, y - w - h, (w + h) * 3.0, (w + h) * 3.0, color_at(1.0));
            let center = put(center);
            let edge = put([0.0, 0.0]);
            let radius = [put(radius)[0] - edge[0], put(radius)[1] - edge[1]];
            for i in (0..GRADIENT_STEPS).rev() {
                let part = (i + 1) as f32 / GRADIENT_STEPS as f32;
                let round: Vec<[f32; 2]> = (0..48)
                    .map(|n| (n as f32 / 48.0 * std::f32::consts::TAU).sin_cos())
                    .map(|(s, c)| [center[0] + c * radius[0] * part, center[1] + s * radius[1] * part])
                    .collect();
                pg.polygon(&round, Some(color_at(step(i))), None);
            }
        }
    }
}

fn draw_shape(pg: &mut Page, wb: &Workbook, shp: &gridcraft_model::Shape, b: &Block, (x, y, w, h): (f32, f32, f32, f32)) {
    let fill = rgb_of(shp.fill, wb);
    let line_width = shp.format.stroke_width_pt().map(|width| width as f32 * b.scale);
    let line = rgb_of(shp.line, wb).filter(|_| !shp.format.no_line).map(|c| (c, line_width.unwrap_or(0.75 * b.k).max(0.25)));
    let angle = if shp.rotation.is_finite() { shp.rotation.to_radians() } else { 0.0 };
    let (sn, cs) = angle.sin_cos();
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let turn = |[px, py]: [f32; 2]| {
        let (dx, dy) = (px - cx, py - cy);
        [cx + dx * cs - dy * sn, cy + dx * sn + dy * cs]
    };
    let figure = gridcraft_xlsx::figure(shp);
    if let Some(shadow) = gridcraft_xlsx::shape_shadow(&wb.theme, shp) {
        draw_shadow(pg, wb, &shadow, if angle == 0.0 { 0.0 } else { shp.rotation }, b.k, (x, y, w, h));
    }
    match shp.kind {
        _ if figure.is_some() => {
            if let Some(figure) = &figure {
                draw_figure(pg, wb, shp, figure, (x, y, w, h), b.k, line.map(|(c, width)| (c, line_width.unwrap_or(width))));
            }
        }
        ShapeKind::Ellipse => {
            let pts: Vec<[f32; 2]> = (0..72)
                .map(|i| {
                    let a = i as f32 / 72.0 * std::f32::consts::TAU;
                    turn([x + w / 2.0 + w / 2.0 * a.cos(), y + h / 2.0 + h / 2.0 * a.sin()])
                })
                .collect();
            pg.polygon(&pts, fill, line);
        }
        ShapeKind::Triangle => {
            let pts = [[x + w / 2.0, y], [x + w, y + h], [x, y + h]].map(turn);
            pg.polygon(&pts, fill, line);
        }
        ShapeKind::Line | ShapeKind::Arrow if shp.format.no_line => {}
        ShapeKind::Line | ShapeKind::Arrow => {
            let c = line.map(|l| l.0).or(fill).unwrap_or([0, 0, 0]);
            let [x0, y0] = turn([x, y]);
            let [x1, y1] = turn([x + w, y + h]);
            pg.stroke_line(x0, y0, x1, y1, line_width.unwrap_or(b.k).max(0.3), c);
            if shp.kind == ShapeKind::Arrow {
                let ang = h.atan2(w);
                let al = 8.0 * b.k;
                let p = |da: f32| turn([x + w - al * (ang + da).cos(), y + h - al * (ang + da).sin()]);
                pg.polygon(&[turn([x + w, y + h]), p(0.4), p(-0.4)], Some(c), None);
            }
        }
        _ => {
            let pts = [[x, y], [x + w, y], [x + w, y + h], [x, y + h]].map(turn);
            pg.polygon(&pts, fill, line);
        }
    }
    if shp.text.is_empty() {
        return;
    }
    use gridcraft_model::{ShapeTextAlign, ShapeTextAnchor};
    let (x, y, w, h) = figure.map_or((x, y, w, h), |f| (x + f.text[0] * b.k, y + f.text[1] * b.k, f.text[2] * b.k, f.text[3] * b.k));
    if let Some(text) = gridcraft_xlsx::shape_text(shp) {
        pg.save();
        if angle != 0.0 {
            pg.turn(Point::new(cx, cy), shp.rotation, false, false);
        }
        let middle = Point::new(x + w / 2.0, y + h / 2.0);
        if text.turn != 0.0 {
            pg.turn(middle, text.turn, false, false);
        }
        let (w, h) = if text.sideways { (h, w) } else { (w, h) };
        super::text::draw_shape_text(pg, b, &text, (middle.x - w / 2.0, middle.y - h / 2.0, w, h));
        pg.restore();
        return;
    }
    let fm = &shp.format;
    let text_box = shp.kind == ShapeKind::TextBox;
    let size = fm.font_size.unwrap_or(11.0).clamp(1.0, 4000.0) * b.scale;
    let font = Font::named(fm.font.as_deref().unwrap_or(&wb.theme.minor_font), fm.bold, fm.italic);
    let color = fm.text_color.and_then(|c| rgb_of(c, wb)).unwrap_or([0, 0, 0]);
    let align = fm.align.unwrap_or(if text_box { ShapeTextAlign::Left } else { ShapeTextAlign::Center });
    let anchor = fm.anchor.unwrap_or(if text_box { ShapeTextAnchor::Top } else { ShapeTextAnchor::Middle });
    let lines = wrap_lines(&shp.text, font, size, (w - 4.0 * b.k).max(size), TextDirection::Auto);
    let block_h = lines.len().min(500) as f32 * size * 1.2;
    let mut yy = match anchor {
        ShapeTextAnchor::Top => y + 2.0 * b.k,
        ShapeTextAnchor::Middle => y + (h - block_h) / 2.0,
        ShapeTextAnchor::Bottom => y + h - 2.0 * b.k - block_h,
    } + size * 0.8;
    for l in lines.iter().take(500) {
        let lw = gridcraft_pdf::text_width_with_direction(font, size, &l.text, l.direction);
        let lx = match align {
            ShapeTextAlign::Left => x + 2.0 * b.k,
            ShapeTextAlign::Center => x + (w - lw) / 2.0,
            ShapeTextAlign::Right => x + w - 2.0 * b.k - lw,
        };
        // WordArt's drop shadow: the line again, offset, in the shadow colour (under the text).
        if let Some(sc) = fm.text_shadow.and_then(|c| rgb_of(c, wb)) {
            let off = (size * 0.06).max(0.5);
            let [sx, sy] = turn([lx + off, yy + off]);
            pg.text_rotated_with_direction(Baseline { origin: Point::new(sx, sy), angle }, size, font, sc, &l.text, l.direction);
        }
        // WordArt's text outline, as on screen: the line in the outline colour, offset in eight
        // directions by half the outline width, under the filled text.
        if let Some((c, ow)) = fm.text_outline
            && let Some(oc) = rgb_of(c, wb)
        {
            let d = (ow * b.scale / 2.0).clamp(0.25, 20.0);
            for (dx, dy) in [(-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (-1.0, 0.0), (1.0, 0.0), (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0)] {
                let [ox, oy] = turn([lx + dx * d, yy + dy * d]);
                pg.text_rotated_with_direction(Baseline { origin: Point::new(ox, oy), angle }, size, font, oc, &l.text, l.direction);
            }
        }
        let [tx, ty] = turn([lx, yy]);
        pg.text_rotated_with_direction(Baseline { origin: Point::new(tx, ty), angle }, size, font, color, &l.text, l.direction);
        yy += size * 1.2;
    }
}
