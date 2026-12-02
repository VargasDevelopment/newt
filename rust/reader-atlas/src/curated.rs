//! Sparse overrides of the default reading atlas.
use super::*;

struct Face {
    masks: &'static [u32],
    ranks: &'static [u16],
    glyphs: &'static [AtlasGlyph],
    bitmap: &'static [u8],
    classes: &'static [AtlasKernClasses],
    rows: &'static [u16],
    cols: &'static [u8],
    values: &'static [i8],
}

impl Face {
    fn slot(&self, index: usize) -> Option<usize> {
        let mask = self.masks[index / 32];
        let bit = 1 << (index % 32);
        (mask & bit != 0).then(|| {
            usize::from(self.ranks[index / 32]) + (mask & (bit - 1)).count_ones() as usize
        })
    }

    fn kern(&self, left: usize, right: usize) -> i32 {
        let row = usize::from(self.classes[left].left);
        let col = self.classes[right].right;
        let start = usize::from(self.rows[row]);
        let end = usize::from(self.rows[row + 1]);
        self.cols[start..end].binary_search(&col).map_or(0, |i| i32::from(self.values[start + i]))
    }
}

struct NativeFace {
    glyphs: &'static [NativeGlyph],
    bitmap: &'static [u8],
}

struct NativeSize {
    px: u16,
    faces: [NativeFace; 4],
}

struct Typeface {
    id: &'static str,
    layout_digest: [u8; 32],
    faces: [Face; 4],
    native: &'static [NativeSize],
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/catalog.rs"));
const _: () = assert!(matches!(CURATED[0].id.as_bytes(), b"newt-reading-serif"));
const PICTURE_DIGESTS: [[u8; 32]; CURATED.len()] = {
    let mut hex = env!("NEWT_CURATED_PICTURE_DIGESTS").as_bytes();
    let mut digests = [[0; 32]; CURATED.len()];
    let mut i = 0;
    while i < digests.len() {
        let (digest, rest) = hex.split_at(64);
        digests[i] = decode_digest(digest);
        hex = rest;
        i += 1;
    }
    assert!(hex.is_empty());
    digests
};

fn selected(font: ReadingFont) -> Option<&'static Typeface> {
    match font {
        ReadingFont::Lexend => None,
        ReadingFont::Serif => Some(CURATED[0]),
    }
}

#[cfg(test)]
pub(super) fn ids() -> impl Iterator<Item = &'static str> {
    CURATED.iter().map(|font| font.id)
}

pub fn layout_digest(font: ReadingFont) -> &'static [u8; 32] {
    match font {
        ReadingFont::Lexend => &IDENTITY_SHA256,
        ReadingFont::Serif => &CURATED[0].layout_digest,
    }
}

pub fn picture_digest(font: ReadingFont) -> &'static [u8; 32] {
    match font {
        ReadingFont::Lexend => &LEXEND_PICTURE_DIGEST,
        ReadingFont::Serif => &PICTURE_DIGESTS[0],
    }
}

fn face(font: ReadingFont, style: u8) -> Option<&'static Face> {
    Some(&selected(font)?.faces[usize::from(style & 3)])
}

pub(super) fn advance16(font: ReadingFont, style: u8, index: usize) -> Option<u16> {
    let face = face(font, style)?;
    Some(face.glyphs[face.slot(index)?].advance16)
}

pub(super) fn kern_override(font: ReadingFont, style: u8, left: usize, right: usize) -> Option<i32> {
    let face = face(font, style)?;
    match (face.slot(left), face.slot(right)) {
        (Some(l), Some(r)) => Some(face.kern(l, r)),
        (None, None) => None,
        _ => Some(0),
    }
}

pub(super) fn shape(font: ReadingFont, style: u8, index: usize, size: i32) -> Option<Shape> {
    let font = selected(font)?;
    let style = usize::from(style & 3);
    let face = &font.faces[style];
    let slot = face.slot(index)?;
    if index < LEGACY && let Some(native) = font.native.iter().find(|n| i32::from(n.px) == size) {
        let face = &native.faces[style];
        let g = &face.glyphs[slot];
        let (pixels, band) = bitmap(face.bitmap, g.offset, |i| {
            let base = &face.glyphs[i];
            (base.width, base.height, base.offset)
        });
        return Some(Shape { width: g.width, height: g.height, left: g.left, top: g.top, px: size, pixels, band });
    }
    let g = &face.glyphs[slot];
    let (pixels, band) = bitmap(face.bitmap, g.offset, |i| {
        let base = &face.glyphs[i];
        (base.width, base.height, base.offset)
    });
    Some(Shape { width: g.width, height: g.height, left: g.left, top: g.top, px: PROFILE_SIZE.into(), pixels, band })
}

// The trim byte's blank sentinel escapes to a big-endian base slot plus
// its x/y position, or 0xff to keep the glyph blank. Base slots fit in 11 bits.
fn bitmap(
    pool: &'static [u8], offset: u16, base: impl FnOnce(usize) -> (u8, u8, u16),
) -> (&'static [u8], Option<Band>) {
    let pixels = &pool[usize::from(offset)..];
    let [0xff, hi @ 0..=7, lo, x, y, rest @ ..] = pixels else { return (pixels, None); };
    let slot = usize::from(u16::from_be_bytes([*hi, *lo]));
    let (width, height, start) = base(slot);
    let Some((&trim, bits)) = pool.get(usize::from(start)..).and_then(|base| base.split_first()) else {
        return (pixels, None);
    };
    let band = Band {
        x: usize::from(*x),
        y: usize::from(*y),
        width: usize::from(width) - usize::from(trim & 3) - usize::from((trim >> 2) & 3),
        height: usize::from(height) - usize::from((trim >> 4) & 7) - usize::from(trim >> 7),
        bits,
    };
    (rest, Some(band))
}

pub(super) struct Band {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    bits: &'static [u8],
}

impl Band {
    pub(super) fn row(&self, row: usize, width: usize, pixels: &'static [u8]) -> Row {
        if (self.y..self.y + self.height).contains(&row) {
            Row { left: self.x, width: self.width, bit: (row - self.y) * self.width, pixels: self.bits }
        } else {
            let residual = if row < self.y { row } else { row - self.height };
            Row { left: 0, width, bit: residual * width, pixels }
        }
    }
}

pub(super) struct Row {
    pub(super) left: usize,
    pub(super) width: usize,
    pub(super) bit: usize,
    pub(super) pixels: &'static [u8],
}
