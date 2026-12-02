//! Reading glyph and kerning atlas (`NewtReadingAtlas`). MIT; font data OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
#![allow(non_upper_case_globals)]
use newt_core::{frame, page_renderer::Font};

#[repr(C)]
struct AtlasGlyph { width: u8, height: u8, advance16: u16, left: i8, top: i8, offset: u16 }
#[repr(C)]
struct AtlasKern { key: u16, value16: i8 }
#[repr(C)]
struct AtlasKernClasses { left: u8, right: u8 }
#[repr(C)]
struct AddedKernClasses { left: u16, right: u16 }
/// A Latin-core shape rasterized natively at one reading size, stored 1-bit;
/// `offset` is relative to its face's `base` in that size's bitmap.
#[repr(C)]
struct NativeGlyph { width: u8, height: u8, left: i8, top: i8, offset: u16 }
struct NativeFace { base: u32, glyphs: [NativeGlyph; LEGACY] }
struct NativeSize { px: u16, bitmap: &'static [u8], faces: [NativeFace; 4] }
mod data { use super::{AtlasGlyph, AtlasKern, AtlasKernClasses, AddedKernClasses}; include!("data.rs"); }
use data::*;
const _: () = assert!(core::mem::size_of::<AtlasGlyph>() == 8);
const _: () = assert!(core::mem::size_of::<AtlasKern>() == 4);
const _: () = assert!(core::mem::size_of::<AtlasKernClasses>() == 2);
const _: () = assert!(core::mem::size_of::<AddedKernClasses>() == 4);
const _: () = assert!(core::mem::size_of::<NativeGlyph>() == 6);
pub const PROFILE_SIZE: u16 = 30;
mod identity;
pub use identity::{IDENTITY, IDENTITY_SHA256};
const ASCII: usize = 95;
const LEGACY: usize = ASCII + kReaderExtraCodepoints.len();
const COUNT: usize = LEGACY + kReaderAddedCodepoints.len();

mod faces;
use faces::{Face, AddedFace, face, added};
mod native;
#[cfg(any(test, feature = "experimental-reader-font"))]
mod curated;

#[cfg(any(test, feature = "experimental-reader-font"))]
pub use curated::{active, select};

pub fn identity() -> u32 {
    #[cfg(any(test, feature = "experimental-reader-font"))]
    { let d = layout_digest(); return u32::from_be_bytes([d[0], d[1], d[2], d[3]]); }
    #[cfg(not(any(test, feature = "experimental-reader-font")))]
    { IDENTITY }
}

pub fn layout_digest() -> &'static [u8; 32] {
    #[cfg(any(test, feature = "experimental-reader-font"))]
    { curated::layout_digest() }
    #[cfg(not(any(test, feature = "experimental-reader-font")))]
    { &IDENTITY_SHA256 }
}

pub fn picture_font() -> newt_core::resume_picture::FontKey {
    #[cfg(any(test, feature = "experimental-reader-font"))]
    { curated::picture_font() }
    #[cfg(not(any(test, feature = "experimental-reader-font")))]
    { PICTURE_FONT }
}

/// The selection and data of the atlas used to draw a resume picture.
pub const PICTURE_FONT: newt_core::resume_picture::FontKey = newt_core::resume_picture::FontKey {
    selection: 0,
    digest: decode_digest(env!("NEWT_READER_ATLAS_SHA256").as_bytes()),
};
const fn decode_digest(hex: &[u8]) -> [u8; 32] {
    const fn nibble(byte: u8) -> u8 {
        if byte >= b'0' && byte <= b'9' {
            return byte - b'0';
        }
        assert!(byte >= b'a' && byte <= b'f', "invalid atlas digest");
        byte - b'a' + 10
    }
    assert!(hex.len() == 64);
    let mut digest = [0; 32];
    let mut index = 0;
    while index < digest.len() {
        digest[index] = (nibble(hex[2 * index]) << 4) | nibble(hex[2 * index + 1]);
        index += 1;
    }
    digest
}

fn glyph_index(cp: u32) -> usize {
    if (32..=126).contains(&cp) { return (cp - 32) as usize; }
    let Ok(cp) = u16::try_from(cp) else { return COUNT; };
    if let Ok(i) = kReaderExtraCodepoints.binary_search(&cp) { return ASCII + i; }
    kReaderAddedCodepoints.binary_search(&cp).map_or(COUNT, |i| LEGACY + i)
}
fn glyph(f: &Face, a: &AddedFace, index: usize) -> &'static AtlasGlyph {
    if index < ASCII { &f.glyphs[index] }
    else if index < LEGACY { &f.extra[index - ASCII] }
    else { &a.glyphs[index - LEGACY] }
}
const fn range(first: u32, last: u32) -> u32 { (first << 12) | (last - first) }
const IGNORABLE: [u32; 17] = [range(0xad,0xad), range(0x34f,0x34f), range(0x61c,0x61c), range(0x115f,0x1160), range(0x17b4,0x17b5), range(0x180b,0x180f), range(0x200b,0x200f), range(0x202a,0x202e), range(0x2060,0x206f), range(0x3164,0x3164), range(0xfe00,0xfe0f), range(0xfeff,0xfeff), range(0xffa0,0xffa0), range(0xfff0,0xfff8), range(0x1bca0,0x1bca3), range(0x1d173,0x1d17a), range(0xe0000,0xe0fff)];
fn ignorable(cp: u32) -> bool {
    for &entry in &IGNORABLE { let first = entry >> 12; if cp < first { return false; } if cp - first <= (entry & 0xfff) { return true; } }
    false
}
fn semantic(f: &Face, a: &AddedFace, cp: u32, style: u8) -> i32 {
    if (0x2000..=0x200a).contains(&cp) || cp == 0x202f || cp == 0x205f { return 3 * advance16(f, a, glyph_index(cp), style); }
    if cp == 0x3000 { return 1440; }
    if matches!(cp, 0x85 | 0x2028 | 0x2029) || ignorable(cp) { 0 } else { -1 }
}
pub const fn effective_size(px: u16) -> i32 { if px < 8 { 8 } else if px > 90 { 90 } else { px as i32 } }
fn rounded(value16: i32, px: i32) -> i32 { (value16 * px + 240) / 480 }
fn scaled(value: i32, px: i32) -> i32 { resized(value, px, 30) }
fn resized(value: i32, px: i32, from: i32) -> i32 { let n = (value.abs() * px + from / 2) / from; if value < 0 { -n } else { n } }
fn advance16(f: &Face, a: &AddedFace, index: usize, _style: u8) -> i32 {
    #[cfg(any(test, feature = "experimental-reader-font"))]
    if let Some(advance) = curated::advance16(_style, index) { return advance.into(); }
    glyph(f, a, index).advance16.into()
}
fn cell(f: &Face, a: &AddedFace, index: usize, size: i32, style: u8) -> i32 {
    if index < COUNT { rounded(advance16(f,a,index,style), size) } else { size }
}
fn kern(f: &Face, a: &AddedFace, left: usize, right: usize) -> i32 {
    if left >= LEGACY || right >= LEGACY {
        let row = usize::from(a.classes[left].left); let col = a.classes[right].right;
        let start = usize::from(a.rows[row]); let end = usize::from(a.rows[row+1]);
        return a.cols[start..end].binary_search(&col).map_or(0, |i| i32::from(a.values[start+i]));
    }
    if f.ascii.is_empty() || left >= ASCII || right >= ASCII {
        let row = usize::from(f.classes[left].left); let col = f.classes[right].right;
        if row == 0 || col == 0 { return 0; }
        for i in usize::from(f.rows[row-1])..usize::from(f.rows[row]) { if f.cols[i] == col-1 { return i32::from(f.values[i]); } }
        return 0;
    }
    let key = (left * ASCII + right) as u16;
    f.ascii.binary_search_by_key(&key, |k| k.key).map_or(0, |i| i32::from(f.ascii[i].value16))
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry { pub width: i32, pub height: i32, pub margin: i32, pub content_bottom: i32, pub bar_y: i32, pub footer_y: i32 }
impl Geometry {
    pub const fn reader(landscape: bool) -> Self {
        let (portrait_width, portrait_height) = (frame::WIDTH as i32, frame::HEIGHT as i32);
        let (width,height) = if landscape { (portrait_height,portrait_width) } else { (portrait_width,portrait_height) };
        Self { width, height, margin: 16, content_bottom: height-48, bar_y: height-42, footer_y: height-33 }
    }
    pub fn valid(self) -> bool {
        frame::is_frame_size(self.width as usize, self.height as usize) && self.margin >= 0 && self.margin < self.width/2 && self.margin < self.height && self.content_bottom >= self.margin && self.content_bottom <= self.height
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrawError { Geometry, Frame }
#[derive(Default)]
pub struct ReaderAtlas;
impl Font for ReaderAtlas {
    fn advance(&mut self, cp: u32, px: u16, style: u8) -> i16 {
        let f = face(style); let a = added(style); let size = effective_size(px);
        if (32..=126).contains(&cp) { return rounded(advance16(f, a, (cp-32) as usize, style), size) as i16; }
        let width = semantic(f,a,cp,style);
        if width >= 0 { ((width*size + 720)/1440) as i16 } else { cell(f,a,glyph_index(cp),size,style) as i16 }
    }
    fn line_height(&mut self, px: u16) -> i16 { scaled(36,effective_size(px)) as i16 }
    fn ascent(&mut self, px: u16) -> i16 { effective_size(px) as i16 }
    fn covers(&mut self, cp: u32) -> bool { glyph_index(cp) < COUNT }
    fn kerning(&mut self, left: u32, right: u32, px: u16, style: u8) -> i16 {
        let f = face(style); let a = added(style);
        if semantic(f,a,left,style) >= 0 || semantic(f,a,right,style) >= 0 { return 0; }
        let l = glyph_index(left); let r = glyph_index(right);
        if l >= COUNT || r >= COUNT { return 0; }
        let size = effective_size(px); let advance = advance16(f,a,l,style);
        #[cfg(any(test, feature = "experimental-reader-font"))]
        if let Some(value) = curated::kern_override(style, l, r) {
            return (rounded(advance+value,size)-rounded(advance,size)) as i16;
        }
        (rounded(advance+kern(f,a,l,r),size)-rounded(advance,size)) as i16
    }
    fn ink_extents(&mut self, cp: u32, px: u16, style: u8) -> Option<(i16, i16)> {
        let f = face(style); let a = added(style);
        if semantic(f,a,cp,style) >= 0 { return Some((0, 0)); }
        let found = glyph_index(cp); let index = if found < COUNT { found } else { (b'?' - 32) as usize };
        let size = effective_size(px);
        let g = shape(f,a,style,index,size);
        if g.width == 0 || g.height == 0 { return Some((0, 0)); }
        let h = resized(i32::from(g.height),size,g.px).max(1);
        let top = resized(i32::from(g.top),size,g.px);
        Some((top.max(0) as i16, (h - top).max(0) as i16))
    }
}
/// Original raster bounds and bearings define the resampling grid and layout.
struct Shape {
    width: u8, height: u8, left: i8, top: i8, pixels: &'static [u8], px: i32,
    #[cfg(any(test, feature = "experimental-reader-font"))]
    band: Option<curated::Band>,
}
/// Latin-core glyphs have native shapes at the other reading sizes; everything else resamples 30 px.
fn shape(f: &Face, a: &AddedFace, style: u8, index: usize, size: i32) -> Shape {
    #[cfg(any(test, feature = "experimental-reader-font"))]
    if let Some(shape) = curated::shape(style, index, size) { return shape; }
    if let Some(native) = native::NATIVE.iter().find(|n| i32::from(n.px) == size).filter(|_| index < LEGACY) {
        let face = &native.faces[usize::from(style & 3)];
        let g = &face.glyphs[index];
        let pixels = &native.bitmap[face.base as usize+usize::from(g.offset)..];
        return Shape { width: g.width, height: g.height, left: g.left, top: g.top, pixels, px: size,
            #[cfg(any(test, feature = "experimental-reader-font"))]
            band: None };
    }
    let g = glyph(f,a,index);
    let table = if index >= LEGACY { &kReaderAddedBitmap[a.offsets[index-LEGACY] as usize..] } else if index < ASCII { f.bitmap } else { f.extra_bitmap };
    Shape { width: g.width, height: g.height, left: g.left, top: g.top, pixels: &table[usize::from(g.offset)..], px: PROFILE_SIZE.into(),
        #[cfg(any(test, feature = "experimental-reader-font"))]
        band: None }
}
/// First output coordinate whose nearest-center sample is at least `edge`.
fn sample_start(edge: i32, source: i32, output: i32) -> i32 {
    (2 * output * edge + source - 1) / (2 * source)
}

fn sample_center(at: i32, source: i32, output: i32) -> usize {
    ((2 * at + 1) * source / (2 * output)) as usize
}

/// Copy up to eight bits from the tight bitmap into the high bits of a byte.
fn ink8(pixels: &[u8], bit: usize, count: usize) -> u8 {
    let byte = bit / 8;
    let shift = bit % 8;
    let mut ink = pixels[byte] << shift;
    if shift + count > 8 {
        ink |= pixels[byte + 1] >> (8 - shift);
    }
    ink & (0xffu16 << (8 - count)) as u8
}
impl ReaderAtlas {
    /// Caller owns the exact packed frame; rejection precedes every write.
    pub fn draw(&self, frame: &mut [u8], geometry: Geometry, pen_x: i32, baseline: i32, cp: u32, px: u16, style: u8) -> Result<(),DrawError> {
        if !geometry.valid() { return Err(DrawError::Geometry); }
        if frame.len() != (geometry.width * geometry.height / 8) as usize { return Err(DrawError::Frame); }
        let f = face(style); let a = added(style);
        if semantic(f,a,cp,style) >= 0 { return Ok(()); }
        let found = glyph_index(cp); let index = if found < COUNT { found } else { (b'?' - 32) as usize };
        let size = effective_size(px);
        let g = shape(f,a,style,index,size);
        if g.width == 0 || g.height == 0 { return Ok(()); }
        let Some((&trim, pixels)) = g.pixels.split_first() else { return Ok(()); };
        if trim == 0xff { return Ok(()); }
        let inset_x = i32::from(trim & 3);
        let inset_y = i32::from((trim >> 4) & 7);
        let right = i32::from(g.width) - i32::from((trim >> 2) & 3);
        let bottom = i32::from(g.height) - i32::from(trim >> 7);
        let stored_width = (right - inset_x) as usize;

        let width = resized(i32::from(g.width), size, g.px).max(1);
        let height = resized(i32::from(g.height), size, g.px).max(1);
        let left = i64::from(pen_x) + i64::from(resized(i32::from(g.left), size, g.px));
        let top = i64::from(baseline) - i64::from(resized(i32::from(g.top), size, g.px));
        let overhang = if pen_x >= geometry.margin && i64::from(pen_x) + i64::from(cell(f, a, found, size, style)) <= i64::from(geometry.width - geometry.margin) {
            geometry.margin / 2
        } else {
            0
        };
        let clip_left = i64::from(geometry.margin - overhang);
        let clip_right = i64::from(geometry.width - geometry.margin + overhang);
        let clip_top = i64::from(geometry.margin);
        let clip_bottom = i64::from(geometry.content_bottom);
        let frame_stride = geometry.width as usize / 8;
        if size == g.px && left + i64::from(inset_x) >= clip_left && left + i64::from(right) <= clip_right
            && top + i64::from(inset_y) >= clip_top && top + i64::from(bottom) <= clip_bottom
        {
            let x = (left + i64::from(inset_x)) as usize;
            let y = (top + i64::from(inset_y)) as usize;
            let shift = x % 8;
            for row in 0..(bottom - inset_y) as usize {
                #[cfg(any(test, feature = "experimental-reader-font"))]
                let (x, shift, stored_width, pixels, row_bit) = if let Some(band) = &g.band {
                    let row = band.row(row, stored_width, pixels);
                    let x = x + row.left;
                    (x, x % 8, row.width, row.pixels, row.bit)
                } else {
                    (x, shift, stored_width, pixels, row * stored_width)
                };
                #[cfg(not(any(test, feature = "experimental-reader-font")))]
                let row_bit = row * stored_width;
                let target = (y + row) * frame_stride + x / 8;
                for col in (0..stored_width).step_by(8) {
                    let ink = ink8(pixels, row_bit + col, (stored_width - col).min(8));
                    let byte = target + col / 8;
                    frame[byte] |= ink >> shift;
                    let carry = ((u16::from(ink) << (8 - shift)) & 255) as u8;
                    if carry != 0 { frame[byte + 1] |= carry; }
                }
            }
            return Ok(());
        }

        // Trim in source coordinates. Cropping before resizing would change
        // both the rounding and which source pixel a destination pixel samples.
        let first_col = i64::from(sample_start(inset_x, g.width.into(), width)).max(clip_left - left);
        let last_col = i64::from(sample_start(right, g.width.into(), width)).min(clip_right - left);
        let first_row = i64::from(sample_start(inset_y, g.height.into(), height)).max(clip_top - top);
        let last_row = i64::from(sample_start(bottom, g.height.into(), height)).min(clip_bottom - top);
        if first_col >= last_col || first_row >= last_row { return Ok(()); }
        for row in first_row as i32..last_row as i32 {
            let y = (top + i64::from(row)) as usize;
            let source_row = sample_center(row, g.height.into(), height);
            let row_bit = (source_row - inset_y as usize) * stored_width;
            #[cfg(any(test, feature = "experimental-reader-font"))]
            let (pixels, row_bit, first_col, last_col, source_left) = if let Some(band) = &g.band {
                let row = band.row(source_row - inset_y as usize, stored_width, pixels);
                let source_left = inset_x as usize + row.left;
                let row_start = sample_start(source_left as i32, g.width.into(), width);
                let row_end = sample_start((source_left + row.width) as i32, g.width.into(), width);
                (row.pixels, row.bit, first_col.max(i64::from(row_start)), last_col.min(i64::from(row_end)), source_left)
            } else {
                (pixels, row_bit, first_col, last_col, inset_x as usize)
            };
            #[cfg(not(any(test, feature = "experimental-reader-font")))]
            let source_left = inset_x as usize;
            for col in first_col as i32..last_col as i32 {
                let source_col = sample_center(col, g.width.into(), width);
                let source_bit = row_bit + source_col - source_left;
                if pixels[source_bit / 8] & (0x80 >> (source_bit % 8)) == 0 { continue; }
                let x = (left + i64::from(col)) as usize;
                frame[y * frame_stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        Ok(())
    }
}
pub mod probe;
#[cfg(test)]
mod safety_tests;
// The exhaustive raster comparison runs in the atlas gate's optimized test.
#[cfg(all(test, not(debug_assertions)))]
mod equivalence;

#[cfg(all(test, not(debug_assertions)))]
mod curated_equivalence;
