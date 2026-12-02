//! Sparse overrides of the default atlas, linked only for font evaluation.
use super::*;
use core::sync::atomic::{AtomicU8, Ordering::Relaxed};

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

const DEFAULT: &str = "newt-reading-atlas";

#[cfg(not(test))]
static ACTIVE: AtomicU8 = AtomicU8::new(experimental_default());
#[cfg(test)]
extern crate std;
#[cfg(test)]
std::thread_local! {
    static ACTIVE: AtomicU8 = const { AtomicU8::new(0) };
}

#[cfg(not(test))]
const fn experimental_default() -> u8 {
    let Some(id) = option_env!("NEWT_EXPERIMENTAL_READER_FONT") else {
        panic!("experimental-reader-font needs NEWT_EXPERIMENTAL_READER_FONT");
    };
    let mut i = 0;
    while i < CURATED.len() {
        let name = CURATED[i].id.as_bytes();
        let id = id.as_bytes();
        if name.len() == id.len() {
            let mut j = 0;
            while j < id.len() && name[j] == id[j] { j += 1; }
            if j == id.len() { return i as u8 + 1; }
        }
        i += 1;
    }
    panic!("NEWT_EXPERIMENTAL_READER_FONT names no curated font");
}

fn with_active<T>(f: impl FnOnce(&AtomicU8) -> T) -> T {
    #[cfg(test)]
    { ACTIVE.with(f) }
    #[cfg(not(test))]
    { f(&ACTIVE) }
}

fn selection() -> u8 { with_active(|active| active.load(Relaxed)) }

fn selected() -> Option<&'static Typeface> {
    selection().checked_sub(1).map(|i| CURATED[usize::from(i)])
}

pub fn select(id: &str) -> bool {
    let found = CURATED.iter().position(|font| font.id == id);
    with_active(|active| active.store(found.map_or(0, |i| i as u8 + 1), Relaxed));
    found.is_some() || id == DEFAULT
}

pub fn active() -> &'static str { selected().map_or(DEFAULT, |font| font.id) }

#[cfg(test)]
pub(super) fn ids() -> impl Iterator<Item = &'static str> {
    core::iter::once(DEFAULT).chain(CURATED.iter().map(|font| font.id))
}

pub(super) fn layout_digest() -> &'static [u8; 32] {
    selected().map_or(&IDENTITY_SHA256, |font| &font.layout_digest)
}

pub(super) fn picture_font() -> newt_core::resume_picture::FontKey {
    let selection = selection();
    let Some(i) = selection.checked_sub(1) else { return PICTURE_FONT; };
    newt_core::resume_picture::FontKey {
        selection,
        digest: PICTURE_DIGESTS[usize::from(i)],
    }
}

fn face(style: u8) -> Option<&'static Face> {
    Some(&selected()?.faces[usize::from(style & 3)])
}

pub(super) fn advance16(style: u8, index: usize) -> Option<u16> {
    let face = face(style)?;
    Some(face.glyphs[face.slot(index)?].advance16)
}

pub(super) fn kern_override(style: u8, left: usize, right: usize) -> Option<i32> {
    let face = face(style)?;
    match (face.slot(left), face.slot(right)) {
        (Some(l), Some(r)) => Some(face.kern(l, r)),
        (None, None) => None,
        _ => Some(0),
    }
}

pub(super) fn shape(style: u8, index: usize, size: i32) -> Option<Shape> {
    let font = selected()?;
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
    let (&trim, bits) = pool[usize::from(start)..].split_first().unwrap();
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
