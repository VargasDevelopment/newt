use crate::{cstr, data};
// Home labels share the glyph layout and can be 257 pixels wide.
// Keep the wide fields together so each stamp fits in 12 aligned bytes.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Stamp {
    pub offset: u32,
    pub size: u16,
    pub w: u16,
    pub x: i8,
    pub y: i8,
    pub h: u8,
    pub packed: bool,
}
#[repr(C)]
pub struct Glyph {
    pub stamp: Stamp,
    pub advance: i16,
}

// High to low: face (4), left (7), right (7), signed adjustment (14).
// The high bits preserve the atlas's lexicographic search order.
#[repr(transparent)]
pub struct Kern(u32);

impl Kern {
    const ADJUSTMENT_BITS: u32 = 14;

    const fn key(face: u8, left: u8, right: u8) -> u32 {
        ((face as u32) << 14) | ((left as u32) << 7) | right as u32
    }

    pub const fn new(face: u8, left: u8, right: u8, adjustment: i16) -> Self {
        assert!(face < 16 && left < 128 && right < 128);
        assert!(adjustment >= -8192 && adjustment <= 8191);
        let key = Self::key(face, left, right);
        let mask = (1 << Self::ADJUSTMENT_BITS) - 1;
        Self((key << Self::ADJUSTMENT_BITS) | (adjustment as u32 & mask))
    }

    fn adjustment(&self) -> i32 {
        let shift = u32::BITS - Self::ADJUSTMENT_BITS;
        ((self.0 << shift) as i32) >> shift
    }
}

const _: () = assert!(
    core::mem::size_of::<Stamp>() == 12
        && core::mem::size_of::<Glyph>() == 16
        && core::mem::size_of::<Kern>() == 4
);
#[repr(u8)]
#[derive(Clone, Copy)]
pub enum Face {
    R21,
    R24,
    R25,
    R28,
    R32,
    B24,
    B32,
    B36,
    B40,
}
pub const FACE_PIXELS: [u32; 9] = [21, 24, 25, 28, 32, 24, 32, 36, 40];
pub fn index(cp: u32) -> usize {
    match cp {
        32..=126 => (cp - 32) as usize,
        183 => 95,
        8217 => 96,
        8230 => 97,
        _ => 31,
    }
}
/// Home's deliberately narrow decoder is not the strict folding decoder.
pub fn next(text: &[u8], at: &mut usize) -> u32 {
    if *at >= text.len() || text[*at] == 0 {
        return 0;
    }
    let a = text[*at];
    *at += 1;
    if a < 128 {
        return a.into();
    }
    if a == 0xc2 && text.get(*at) == Some(&0xb7) {
        *at += 1;
        return 183;
    }
    if a == 0xe2 && text.get(*at) == Some(&0x80) && matches!(text.get(*at + 1), Some(0x99 | 0xa6)) {
        let cp = if text[*at + 1] == 0x99 { 8217 } else { 8230 };
        *at += 2;
        return cp;
    }
    while *at < text.len() && text[*at] & 0xc0 == 0x80 {
        *at += 1;
    }
    63
}
pub fn glyph(face: Face, cp: u32, phase: u8) -> &'static Glyph {
    assert!(phase < 8);
    &data::GLYPHS[(face as usize * 98 + index(cp)) * 8 + phase as usize]
}
pub fn kern(face: Face, left: u32, right: u32) -> i32 {
    if left == 0 || right == 0 {
        return 0;
    }
    let key = Kern::key(face as u8, index(left) as u8, index(right) as u8);
    match data::KERNS.binary_search_by_key(&key, |k| k.0 >> Kern::ADJUSTMENT_BITS) {
        Ok(i) => data::KERNS[i].adjustment(),
        Err(_) => 0,
    }
}

pub fn width64(text: Option<&[u8]>, face: Face) -> i32 {
    let t = cstr(text);
    let mut at = 0;
    let mut previous = 0;
    let mut width = 0;
    while at < t.len() {
        let cp = next(t, &mut at);
        width += glyph(face, cp, 0).advance as i32 + kern(face, previous, cp);
        previous = cp;
    }
    width
}
pub fn tones(stamp: Stamp, mut emit: impl FnMut(u32, u32)) {
    if stamp.packed {
        for pos in 0..u32::from(stamp.w) * u32::from(stamp.h) {
            emit(
                pos,
                u32::from(
                    (data::RUNS[stamp.offset as usize + pos as usize / 4] >> (6 - 2 * (pos % 4)))
                        & 3,
                ) * 85,
            );
        }
    } else {
        let mut pos = 0;
        for i in (0..stamp.size as usize).step_by(2) {
            for _ in 0..data::RUNS[stamp.offset as usize + i] {
                emit(pos, data::RUNS[stamp.offset as usize + i + 1].into());
                pos += 1;
            }
        }
    }
}
pub fn face(p: u32, bold: bool) -> Face {
    if bold {
        if p >= 40 {
            Face::B40
        } else if p >= 36 {
            Face::B36
        } else if p >= 32 {
            Face::B32
        } else {
            Face::B24
        }
    } else if p >= 32 {
        Face::R32
    } else if p >= 28 {
        Face::R28
    } else if p >= 25 {
        Face::R25
    } else if p >= 24 {
        Face::R24
    } else {
        Face::R21
    }
}
pub fn pixels(w: i32, f: Face, p: u32) -> i32 {
    (w * p as i32 + FACE_PIXELS[f as usize] as i32 * 64 - 1) / (FACE_PIXELS[f as usize] as i32 * 64)
        + 1
}
pub fn text_width(t: Option<&[u8]>, p: u32, bold: bool) -> i32 {
    let p = p.clamp(8, 40);
    let f = face(p, bold);
    pixels(width64(t, f), f, p)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    #[test]
    fn signed_adjustments_leave_the_key_intact() {
        for (face, left, right) in [(0, 0, 0), (15, 127, 127)] {
            for value in [-8192, -1, 0, 8191] {
                let k = Kern::new(face, left, right, value);
                assert_eq!(k.0 >> Kern::ADJUSTMENT_BITS, Kern::key(face, left, right));
                assert_eq!(k.adjustment(), i32::from(value));
            }
        }
    }

    #[test]
    fn kerning_rejects_fields_that_would_truncate() {
        for (face, left, right, value) in [
            (16, 0, 0, 0),
            (0, 128, 0, 0),
            (0, 0, 128, 0),
            (0, 0, 0, -8193),
            (0, 0, 0, 8192),
        ] {
            assert!(std::panic::catch_unwind(|| Kern::new(face, left, right, value)).is_err());
        }
    }

    #[test]
    fn kerning_keys_are_strictly_ordered_and_searchable_at_both_ends() {
        let keys = data::KERNS.iter().map(|k| k.0 >> Kern::ADJUSTMENT_BITS);
        assert!(keys.is_sorted_by(|a, b| a < b));
        assert_eq!(kern(Face::R21, '!' as u32, '*' as u32), 194);
        assert_eq!(kern(Face::B40, '…' as u32, '’' as u32), -243);
        assert_eq!(kern(Face::B40, '…' as u32, '…' as u32), 0);
    }
}
