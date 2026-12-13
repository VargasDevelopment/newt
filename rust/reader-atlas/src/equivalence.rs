extern crate std;

use super::*;

// Fingerprints from the pre-packing host atlas (68a1cf5): four raw
// kerning matrices and 83 size fingerprints per style, little-endian u64s.
// The oracle needs no copy of the old native bitmap files.
const FROZEN: &[u8; 4 * (1 + 83) * 8] = include_bytes!("../../tests/reader_atlas/frozen_ink.bin");

fn frozen(style: u8, slot: usize) -> u64 {
    let at = (usize::from(style) * 84 + slot) * 8;
    u64::from_le_bytes(FROZEN[at..at + 8].try_into().unwrap())
}

/// The frozen hashes predate the ink box, so they pin the clip at the layout box.
pub(super) fn layout_clip(geometry: Geometry) -> Geometry {
    Geometry { ink_top: geometry.margin, ink_bottom: geometry.content_bottom, ..geometry }
}

pub(super) fn digest(hash: &mut u64, value: u64) {
    *hash = (*hash ^ value).wrapping_mul(0x100000001b3);
}

#[test]
fn all_sizes_match_frozen_atlas() {
    let mut atlas = ReaderAtlas::default();
    let geometry = layout_clip(Geometry::reader(false));
    let blank = std::vec![0u8; (geometry.width * geometry.height / 8) as usize];
    let mut frame = blank.clone();
    let codepoints: std::vec::Vec<_> = (32..=126)
        .chain(kReaderExtraCodepoints.iter().chain(&kReaderAddedCodepoints).map(|&cp| u32::from(cp)))
        .chain([0x4e00, 0x200b, 0x3000])
        .collect();
    for style in 0..4 {
        let (f, a) = (face(style), added(style));
        // Fingerprint the entire raw kerning matrix, then exercise every pair
        // that can adjust the pen through the public API at every text size.
        let mut matrix = 0u64;
        let mut pairs = std::vec::Vec::new();
        for (i, &left) in codepoints[..COUNT].iter().enumerate() {
            for (j, &right) in codepoints[..COUNT].iter().enumerate() {
                let value = kern(f, a, i, j);
                digest(&mut matrix, value as u64);
                if value != 0 {
                    pairs.push((left, right));
                }
            }
        }
        assert_eq!(matrix, frozen(style, 0), "frozen atlas kerning matrix, style {style}");
        for px in 8..=90 {
            let size = effective_size(px);
            let mut hash = 0u64;
            for &(left, right) in &pairs {
                digest(&mut hash, atlas.kerning(left, right, px, style) as u64);
            }
            for &cp in &codepoints {
                digest(&mut hash, atlas.advance(cp, px, style) as u64);
                digest(&mut hash, atlas.kerning(cp, u32::from(b'V'), px, style) as u64);
                let (above, below) = atlas.ink_extents(cp, px, style).unwrap();
                digest(&mut hash, above as u64);
                digest(&mut hash, below as u64);
                let found = glyph_index(cp);
                let index = if found < COUNT { found } else { usize::from(b'?' - 32) };
                let g = shape(ReadingFont::Lexend, f, a, style, index, size);
                let width = resized(i32::from(g.width), size, g.px).max(1);
                let height = resized(i32::from(g.height), size, g.px).max(1);
                let left = resized(i32::from(g.left), size, g.px);
                let top = resized(i32::from(g.top), size, g.px);
                for (pen, baseline) in [
                    (96, 220),
                    (99, 220),
                    (geometry.margin - left - width / 2, geometry.margin + top - height / 2),
                ] {
                    check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                        (cp, px, style), (pen, baseline), (pen + left, baseline - top, width, height));
                }
                // Native-size copies need to agree with the per-pixel path
                // even when one column or row crosses the corresponding clip.
                if size == g.px {
                    for landscape in [false, true] {
                        let mut geometry = layout_clip(Geometry::reader(landscape));
                        // An inset of 2 lets glyphs that overhang their advance
                        // reach the relaxed clip. The product margin also
                        // exercises cells that overflow and keep the strict clip.
                        for margin in [geometry.margin, 2] {
                            geometry = layout_clip(Geometry { margin, ..geometry });
                            for dx in -4..=1 {
                                for clip in [margin, margin - margin / 2] {
                                    let x = clip + dx;
                                    check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                        (cp, px, style), (x - left, 220), (x, 220 - top, width, height));
                                    // Up to seven blank source rows can precede the ink.
                                    for dy in -8..=1 {
                                        let y = margin + dy;
                                        check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                            (cp, px, style), (x - left, y + top), (x, y, width, height));
                                    }
                                }
                            }
                            for dy in -8..=1 {
                                let y = margin + dy;
                                check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                    (cp, px, style), (96, y + top), (96 + left, y, width, height));
                            }
                            for right in [geometry.width - margin, geometry.width - margin / 2] {
                                // Probe either side of the ink edge. Up to
                                // three blank source columns can follow it.
                                for dx in -1..=4 {
                                    let x = right - width + dx;
                                    check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                        (cp, px, style), (x - left, 220), (x, 220 - top, width, height));
                                }
                            }
                            for dy in -1..=2 {
                                let y = geometry.content_bottom - height + dy;
                                check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                    (cp, px, style), (96, y + top), (96 + left, y, width, height));
                                // Probe both clips together at the lower-right corner.
                                for right in [geometry.width - margin, geometry.width - margin / 2] {
                                    for dx in -1..=4 {
                                        let x = right - width + dx;
                                        check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                                            (cp, px, style), (x - left, y + top), (x, y, width, height));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            assert_eq!(hash, frozen(style, usize::from(px) - 7),
                "frozen atlas ink and metrics, style {style}, {px} px");
        }
    }
}

pub(super) fn check_placement(
    hash: &mut u64, atlas: &ReaderAtlas, frame: &mut [u8], blank: &[u8], geometry: Geometry,
    (cp, px, style): (u32, u16, u8), (pen, baseline): (i32, i32),
    (x, y, width, height): (i32, i32, i32, i32),
) {
    let stride = geometry.width as usize / 8;
    let start = y.clamp(0, geometry.height) as usize * stride;
    let end = (y + height).clamp(0, geometry.height) as usize * stride;
    let x0 = x.clamp(0, geometry.width) as usize / 8;
    let x1 = ((x + width).clamp(0, geometry.width) as usize).div_ceil(8);
    atlas.draw(frame, geometry, pen, baseline, cp, px, style).unwrap();
    assert!(frame[..start] == blank[..start] && frame[end..] == blank[end..],
        "draw escaped rows for style {style}, {px} px, U+{cp:04X}");
    digest(hash, (start + x0) as u64);
    for row in frame[start..end].chunks_exact_mut(stride) {
        assert!(row[..x0] == blank[..x0] && row[x1..] == blank[x1..stride],
            "draw escaped columns for style {style}, {px} px, U+{cp:04X}");
        for byte in &mut row[x0..x1] {
            digest(hash, u64::from(*byte));
            *byte = 0;
        }
    }
}
