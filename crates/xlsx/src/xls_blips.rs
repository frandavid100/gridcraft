//! The pictures of an `.xls`, which its sheets name by number: each is a record of the workbook's
//! drawing group ([MS-ODRAW] 2.2.22) with a description and the bytes of the picture.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::ops::Range;
use std::sync::Arc;

/// The bytes of a picture and what they are.
pub(crate) type Picture = (Arc<Vec<u8>>, &'static str);

/// Bytes of the drawing group, and those the metafiles of a workbook take once inflated.
const MAX_GROUP: usize = 1 << 30;
const MAX_METAFILES: u64 = 256 << 20;
const MAX_METAFILE: u64 = 64 << 20;

#[derive(Default)]
pub(crate) struct Blips {
    group: Vec<u8>,
    places: Vec<Range<usize>>,
    /// The ones read, so that the objects that show the same picture share it, and what the
    /// metafiles among them take.
    read: RefCell<(HashMap<u32, Option<Picture>>, u64)>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16_at(b, at)?) | u32::from(u16_at(b, at + 2)?) << 16)
}

/// The records in a part of `b`: version and instance, type, and where the content is.
fn records(b: &[u8], part: Range<usize>) -> impl Iterator<Item = (u16, u16, Range<usize>)> {
    let mut at = part.start;
    std::iter::from_fn(move || {
        let start = at + 8;
        if start > part.end {
            return None;
        }
        let end = start.saturating_add(u32_at(b, at + 4)? as usize).min(part.end);
        let record = (u16_at(b, at)?, u16_at(b, at + 2)?, start..end);
        at = end;
        Some(record)
    })
}

impl Blips {
    /// More of the drawing group.
    pub fn add(&mut self, parts: &[&[u8]]) {
        for part in parts {
            if self.group.len() < MAX_GROUP {
                self.group.extend(*part);
            }
        }
    }

    /// Finds the pictures, once the whole group is there.
    pub fn find(&mut self) {
        let all = &self.group;
        self.places = records(all, 0..all.len())
            .filter(|(_, id, _)| *id == 0xF000)
            .flat_map(|(.., part)| records(all, part))
            .filter(|(_, id, _)| *id == 0xF001)
            .flat_map(|(.., part)| records(all, part))
            .filter(|(_, id, _)| *id == 0xF007)
            .map(|(.., part)| part)
            .collect();
    }

    /// The picture with this number, from 1. `None` when it is not in the file, or in a format
    /// that can't be shown.
    pub fn get(&self, number: u32) -> Option<Picture> {
        let mut read = self.read.borrow_mut();
        let (known, metafiles) = &mut *read;
        if let Some(picture) = known.get(&number) {
            return picture.clone();
        }
        let place = self.places.get((number as usize).checked_sub(1)?)?;
        let picture = self.group.get(place.clone()).and_then(|b| picture(b, metafiles)).map(|(data, mime)| (Arc::new(data), mime));
        known.insert(number, picture.clone());
        picture
    }
}

/// A picture from its description: 36 bytes, its name and the record with one or two identifiers,
/// of 16 bytes each, before its bytes.
fn picture(description: &[u8], metafiles: &mut u64) -> Option<(Vec<u8>, &'static str)> {
    let name = usize::from(*description.get(33)?);
    let record = description.get(36 + name..)?;
    let (kind, id, place) = records(record, 0..record.len()).next()?;
    // The instance of each format says with its last bit that there are two identifiers.
    let (kind, body) = (kind >> 4, record.get(place)?);
    let data = body.get(if kind & 1 == 0 { 16 } else { 32 }..)?;
    let whole = |mime| Some((data.get(1..).filter(|b| !b.is_empty())?.to_vec(), mime));
    match (id, kind & !1) {
        (0xF01A, 0x3D4) => metafile(data, false, metafiles),
        (0xF01B, 0x216) => metafile(data, true, metafiles),
        (0xF01D | 0xF02A, 0x46A | 0x6E2) => whole("image/jpeg"),
        (0xF01E, 0x6E0) => whole("image/png"),
        (0xF01F, 0x7A8) => bitmap(data.get(1..)?),
        _ => None,
    }
}

/// An EMF or a WMF: 34 bytes with its size, its bounds and how it is packed, and its bytes. A WMF
/// gets back the header with its bounds, which the file leaves out.
fn metafile(data: &[u8], wmf: bool, taken: &mut u64) -> Option<(Vec<u8>, &'static str)> {
    let signed = |at: usize| u32_at(data, at).map(|v| v as i32);
    let saved = data.get(34..)?;
    let saved = saved.get(..saved.len().min(u32_at(data, 28)? as usize))?;
    let bytes = match *data.get(32)? {
        0x00 => {
            let most = u64::from(u32_at(data, 0)?).min(MAX_METAFILE).min(MAX_METAFILES.saturating_sub(*taken));
            let mut out = vec![];
            flate2::read::ZlibDecoder::new(saved).take(most + 1).read_to_end(&mut out).ok()?;
            if out.len() as u64 > most {
                return None;
            }
            *taken += out.len() as u64;
            out
        }
        0xFE => saved.to_vec(),
        _ => return None,
    };
    if bytes.is_empty() {
        return None;
    }
    if !wmf {
        return Some((bytes, "image/x-emf"));
    }
    let bounds = [signed(4)?, signed(8)?, signed(12)?, signed(16)?];
    let [left, _, right, _] = bounds;
    // Units per inch, of 914400 EMU.
    let (units, emu) = (f64::from(right.saturating_sub(left)), f64::from(signed(20)?));
    let inch = if units > 0.0 && emu > 0.0 { (units * 914_400.0 / emu).round().clamp(1.0, 65_535.0) as u16 } else { 1440 };
    let mut words = vec![0xCDD7u16, 0x9AC6, 0];
    words.extend(bounds.map(|v| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16 as u16));
    words.extend([inch, 0, 0]);
    words.push(words.iter().fold(0, |sum, w| sum ^ w));
    let head = words.iter().flat_map(|w| w.to_le_bytes());
    Some((head.chain(bytes).collect(), "image/x-wmf"))
}

/// A bitmap as a file of its own, with the header that says where its pixels start: after its own
/// header, the masks of its colours and its palette.
fn bitmap(dib: &[u8]) -> Option<(Vec<u8>, &'static str)> {
    let header = u32_at(dib, 0)?;
    if !(12..=124).contains(&header) || dib.len() <= header as usize {
        return None;
    }
    let palette = if header == 12 {
        0
    } else {
        let colors = match (u32_at(dib, 32)?, u16_at(dib, 14)?) {
            (0, bits @ 0..=8) => 1 << bits,
            (used, _) => used.min(256),
        };
        colors * 4 + if header == 40 && u32_at(dib, 16)? == 3 { 12 } else { 0 }
    };
    let total = u32::try_from(dib.len()).ok()?.checked_add(14)?;
    let head = [&b"BM"[..], &total.to_le_bytes(), &[0; 4], &(14 + header + palette).to_le_bytes()].concat();
    Some(([&head, dib].concat(), "image/bmp"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn record(kind: u16, id: u16, body: &[u8]) -> Vec<u8> {
        [&kind.to_le_bytes()[..], &id.to_le_bytes(), &(body.len() as u32).to_le_bytes(), body].concat()
    }

    /// A drawing group with these pictures: instance, type and what comes after the identifiers.
    pub(crate) fn group(pictures: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
        let all = pictures.iter().map(|(kind, id, data)| {
            let body = [vec![7; if kind & 1 == 0 { 16 } else { 32 }], data.clone()].concat();
            record(2, 0xF007, &[vec![0; 36], record(kind << 4, *id, &body)].concat())
        });
        record(0x0F, 0xF000, &[record(0, 0xF006, &[0; 24]), record(0x0F, 0xF001, &all.collect::<Vec<_>>().concat())].concat())
    }

    #[test]
    fn pictures_of_every_format_are_read_and_damaged_ones_are_not() {
        let packed = {
            let mut e = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
            std::io::Write::write_all(&mut e, b"metafile").unwrap();
            e.finish().unwrap()
        };
        let metafile = |packing: u8, size: u32, bytes: &[u8]| {
            let numbers = [size, 0, 0, 100, 50, 914_400, 457_200, bytes.len() as u32];
            [&numbers.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()[..], &[packing, 0xFE], bytes].concat()
        };
        let dib = [&40u32.to_le_bytes()[..], &[0; 10], &[24, 0], &[0; 24], &[1, 2, 3, 0]].concat();
        let whole = group(&[
            (0x6E0, 0xF01E, b"\xFFpng".to_vec()),
            (0x46B, 0xF01D, b"\xFFjpeg".to_vec()),
            (0x3D4, 0xF01A, metafile(0, 8, &packed)),
            (0x216, 0xF01B, metafile(0xFE, 8, b"metafile")),
            (0x7A8, 0xF01F, [&[0xFF][..], &dib].concat()),
            // One that says it is smaller than it is, and one in a format of the old Macs.
            (0x3D4, 0xF01A, metafile(0, 3, &packed)),
            (0x542, 0xF01C, metafile(0, 8, &packed)),
        ]);
        let blips = |bytes: &[u8]| {
            let mut b = Blips::default();
            b.add(&[bytes]);
            b.find();
            b
        };
        let all = blips(&whole);
        let read = |n: u32| all.get(n).map(|(data, mime)| (data.to_vec(), mime));
        assert_eq!(read(1), Some((b"png".to_vec(), "image/png")));
        assert_eq!(read(2), Some((b"jpeg".to_vec(), "image/jpeg")));
        assert_eq!(read(3), Some((b"metafile".to_vec(), "image/x-emf")));
        let (wmf, mime) = read(4).unwrap();
        assert_eq!((&wmf[..6], wmf.len(), &wmf[22..], mime), (&[0xD7, 0xCD, 0xC6, 0x9A, 0, 0][..], 30, &b"metafile"[..], "image/x-wmf"));
        assert_eq!(&wmf[6..16], [0, 0, 0, 0, 100, 0, 50, 0, 100, 0]);
        let (bmp, _) = read(5).unwrap();
        assert_eq!((&bmp[..2], bmp[10], bmp.len()), (&b"BM"[..], 54, 14 + dib.len()));
        assert_eq!([0, 6, 7, 8].map(read), [None, None, None, None]);
        assert!(Arc::ptr_eq(&all.get(1).unwrap().0, &all.get(1).unwrap().0));
        for end in 0..whole.len() {
            let cut = blips(&whole[..end]);
            (1..8).for_each(|n| drop(cut.get(n)));
        }
    }
}
