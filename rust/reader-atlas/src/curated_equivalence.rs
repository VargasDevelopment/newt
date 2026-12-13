extern crate std;

use super::*;
use super::equivalence::{check_placement, digest, layout_clip};

// Fingerprints from the pre-packing Libron host atlas (1ebdb1f).
const FROZEN: &[u8; 4 * 84 * 8] = include_bytes!("../../tests/reader_atlas/frozen_serif.bin");

#[test]
fn all_sizes_match_frozen_serif() {
    let mut atlas = ReaderAtlas::new(ReadingFont::Serif);
    // A zero margin disables the cell-dependent horizontal overhang,
    // so both corner placements straddle the actual clipping boundary.
    let geometry = layout_clip(Geometry { margin: 0, ..Geometry::reader(false) });
    let blank = std::vec![0u8; (geometry.width * geometry.height / 8) as usize];
    let mut frame = blank.clone();
    let codepoints: std::vec::Vec<_> = (32..=126)
        .chain(kReaderExtraCodepoints.iter().chain(&kReaderAddedCodepoints).map(|&cp| u32::from(cp)))
        .collect();
    assert_eq!(codepoints.len(), 2041);

    // Start with every raw pair, including mixed and fallback pairs. Then
    // exercise the public pen adjustment for every nonzero pair at each size.
    for style in 0..4 {
        let mut matrix = 0u64;
        let mut pairs = std::vec::Vec::new();
        for (i, &left) in codepoints.iter().enumerate() {
            for (j, &right) in codepoints.iter().enumerate() {
                let value = curated::kern_override(ReadingFont::Serif, style, i, j)
                    .unwrap_or_else(|| kern(face(style), added(style), i, j));
                digest(&mut matrix, value as u64);
                if value != 0 {
                    pairs.push((left, right));
                }
            }
        }
        check(style, 0, matrix);
        for px in 8..=90 {
            let mut hash = 0u64;
            for &(left, right) in &pairs {
                digest(&mut hash, atlas.kerning(left, right, px, style) as u64);
            }
            for (index, &cp) in codepoints.iter().enumerate() {
                assert!(atlas.covers(cp));
                digest(&mut hash, atlas.advance(cp, px, style) as u64);
                let (above, below) = atlas.ink_extents(cp, px, style).unwrap();
                digest(&mut hash, above as u64);
                digest(&mut hash, below as u64);
                let size = effective_size(px);
                let g = shape(ReadingFont::Serif, face(style), added(style), style, index, size);
                let width = resized(i32::from(g.width), size, g.px).max(1);
                let height = resized(i32::from(g.height), size, g.px).max(1);
                let left = resized(i32::from(g.left), size, g.px);
                let top = resized(i32::from(g.top), size, g.px);
                for (x, y) in [
                    (96, 220), (99, 220),
                    (geometry.margin - width / 2, geometry.margin - height / 2),
                    (geometry.width - geometry.margin - width / 2, geometry.content_bottom - height / 2),
                ] {
                    check_placement(&mut hash, &atlas, &mut frame, &blank, geometry,
                        (cp, px, style), (x - left, y + top), (x, y, width, height));
                }
            }
            check(style, usize::from(px) - 7, hash);
        }
    }
}

fn check(style: u8, slot: usize, actual: u64) {
    let at = (usize::from(style) * 84 + slot) * 8;
    let expected = u64::from_le_bytes(FROZEN[at..at + 8].try_into().unwrap());
    assert_eq!(actual, expected, "frozen serif kerning, ink and metrics, style {style}, slot {slot}");
}
