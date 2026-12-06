use super::{NativeGlyph, Shape, ReadingFont, resized, sample_start};
use newt_core::page_renderer::DropCap;

mod data {
    use super::NativeGlyph;
    const fn g(width: u8, height: u8, left: i8, top: i8, offset: u16) -> NativeGlyph {
        NativeGlyph { width, height, left, top, offset }
    }
    include!("initial_data.rs");
}

pub(super) fn shape(font: ReadingFont, cp: u32) -> Option<Shape> {
    if !(65..=90).contains(&cp) {
        return None;
    }
    let g = &data::GLYPHS[font as usize][(cp - 65) as usize];
    Some(Shape { width: g.width, height: g.height, left: g.left, top: g.top,
                 pixels: &data::BITMAP[usize::from(g.offset)..], px: data::PX, band: None })
}

pub(super) fn metrics(font: ReadingFont, letter: u8, target: i16) -> Option<DropCap> {
    let g = shape(font, u32::from(letter))?;
    let trim = g.pixels[0];
    let top_trim = i32::from((trim >> 4) & 7);
    let bottom = i32::from(g.height) - i32::from(trim >> 7);
    let native_height = bottom - top_trim;
    let mut size = (i32::from(target) * g.px / native_height).max(8);
    if size > 128 {
        return None;
    }
    loop {
        let h = resized(i32::from(g.height), size, g.px);
        let top = sample_start(top_trim, i32::from(g.height), h);
        let end = sample_start(bottom, i32::from(g.height), h);
        if end - top <= i32::from(target) {
            let w = resized(i32::from(g.width), size, g.px);
            let left = sample_start(i32::from(trim & 3), i32::from(g.width), w);
            let right = sample_start(i32::from(g.width) - i32::from((trim >> 2) & 3), i32::from(g.width), w);
            let ascent = resized(i32::from(g.top), size, g.px);
            return Some(DropCap {
                size: size as u16,
                width: (right - left) as i16,
                left: (resized(i32::from(g.left), size, g.px) + left) as i16,
                above: (ascent - top) as i16,
                below: (end - ascent) as i16,
            });
        }
        if size == 8 {
            return None;
        }
        size -= 1;
    }
}
