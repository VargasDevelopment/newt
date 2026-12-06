extern crate std;
use super::*;
#[test]
fn rejects_before_mutating() {
    let f=ReaderAtlas::default(); let mut frame=[0xa5;52272]; let before=frame;
    let mut g=Geometry::reader(true); g.margin=-1;
    assert_eq!(f.draw(&mut frame,g,0,0,65,30,0),Err(DrawError::Geometry));
    assert_eq!(frame,before);
    for n in [0,1,52271] {
        assert_eq!(f.draw(&mut frame[..n],Geometry::reader(true),50,80,65,30,0),Err(DrawError::Frame));
        assert_eq!(frame,before);
    }
}
#[test]
fn unaligned_borrow_and_extreme_coordinates() {
    let f=ReaderAtlas::default(); let mut guarded=[0xa5;52274]; guarded[1..52273].fill(0);
    for (x,y) in [(i32::MIN,i32::MIN),(i32::MAX,i32::MAX)] {
        assert_eq!(f.draw(&mut guarded[1..52273],Geometry::reader(true),x,y,0xffffffff,65535,255),Ok(()));
        assert!(guarded[1..52273].iter().all(|&b|b==0));
    }
    assert_eq!(f.draw(&mut guarded[1..52273],Geometry::reader(true),50,80,65,30,0),Ok(()));
    assert!(guarded[1..52273].iter().any(|&b|b!=0));
    assert_eq!((guarded[0],guarded[52273]),(0xa5,0xa5));
}
#[test]
fn explicit_metric_contract() {
    let mut f=ReaderAtlas::default();
    assert_eq!(f.advance(65,30,0),20);
    assert_eq!(f.kerning(65,86,30,0),-2);
    assert_eq!(f.kerning(44,86,30,0),-4);
    assert_eq!(f.advance(48,30,1),20);
    assert_eq!(f.advance(48,30,0),18);
    assert_eq!(f.advance(0x4e00,0,0),8);
    assert_eq!(f.advance(0x4e00,65535,0),90);
    assert_eq!(f.kerning(0x4e00,86,30,0),0);
    assert_eq!(f.advance(0xe0fff,30,0),0);
    assert!(!f.covers(0xe0fff));
    assert_eq!(f.advance(0x2007,30,3),16);
    assert_eq!(f.advance(0x2008,30,3),8);
    assert_eq!(f.advance(65,30,252),20);
}
#[test]
fn native_shapes_tile_their_bitmaps_exactly() {
    for native in &native::NATIVE {
        let mut end = 0;
        for face in &native.faces {
            assert_eq!(face.base as usize, end, "{} px faces must be contiguous", native.px);
            for g in &face.glyphs {
                assert_eq!(face.base as usize+usize::from(g.offset), end, "{} px shapes must be contiguous", native.px);
                if g.width != 0 && g.height != 0 {
                    let trim = native.bitmap[end];
                    end += 1;
                    if trim != 0xff {
                        let w = usize::from(g.width - (trim & 3) - ((trim >> 2) & 3));
                        let h = usize::from(g.height - ((trim >> 4) & 7) - (trim >> 7));
                        end += (w * h).div_ceil(8);
                    }
                }
            }
        }
        assert_eq!(end, native.bitmap.len());
    }
}
/// Every native glyph at every size and face draws exactly its own 1-bit
/// bitmap, decoded here rather than through `shape`: at a byte-aligned and an
/// unaligned pen (the row copy), and clipped by the margins (the per-pixel path).
#[test]
fn native_sizes_draw_their_own_bitmaps() {
    let atlas=ReaderAtlas::default(); let geometry=Geometry::reader(false);
    let width=geometry.width as usize;
    let mut frame=std::vec![0u8; width*geometry.height as usize/8];
    let mut checked=0;
    for native in &native::NATIVE {
        let size=i32::from(native.px);
        for (style,native_face) in (0u8..).zip(&native.faces) {
            let (f,a)=(face(style),added(style));
            for (index,g) in native_face.glyphs.iter().enumerate() {
                let cp=if index < ASCII { index as u32+32 } else { u32::from(kReaderExtraCodepoints[index-ASCII]) };
                assert_eq!(glyph_index(cp), index);
                if semantic(ReadingFont::Lexend,f,a,cp,style) >= 0 || g.width == 0 || g.height == 0 { continue; }
                let (trim, bits) = native.bitmap[native_face.base as usize+usize::from(g.offset)..].split_first().unwrap();
                if *trim == 0xff { continue; }
                let (inset_x, inset_y) = (i32::from(trim & 3), i32::from((trim >> 4) & 7));
                let w = i32::from(g.width) - inset_x - i32::from((trim >> 2) & 3);
                let h = i32::from(g.height) - inset_y - i32::from(trim >> 7);
                let inked = |x, y| {
                    let bit = (y*w + x) as usize;
                    bits[bit/8] & (0x80>>(bit%8)) != 0
                };
                // (left edge, top edge) of the shape: aligned, unaligned, then clipped at the left and top margins.
                for (left,top) in [(96,300),(99,300),(geometry.margin-w/2-3,geometry.margin-h/2)] {
                    let (pen,baseline)=(left-i32::from(g.left)-inset_x,top+i32::from(g.top)-inset_y);
                    let overhang=if pen >= geometry.margin && pen+cell(ReadingFont::Lexend,f,a,index,size,style) <= geometry.width-geometry.margin { geometry.margin/2 } else { 0 };
                    let (clip_left,clip_right)=(geometry.margin-overhang,geometry.width-geometry.margin+overhang);
                    frame.fill(0);
                    atlas.draw(&mut frame,geometry,pen,baseline,cp,native.px,style).unwrap();
                    for y in (top-2).max(0)..top+h+2 {
                        for x in (left-8).max(0)..(left+w+8).min(geometry.width) {
                            let expected=(left..left+w).contains(&x) && (top..top+h).contains(&y)
                                && (clip_left..clip_right).contains(&x) && (geometry.margin..geometry.content_bottom).contains(&y)
                                && inked(x-left,y-top);
                            let bit=y as usize*width+x as usize;
                            assert_eq!(frame[bit/8] & (0x80>>(bit%8)) != 0, expected,
                                "native glyph must draw its own bitmap: {} px style {style} U+{cp:04X} at ({x},{y}), shape at ({left},{top})", native.px);
                        }
                    }
                    checked+=1;
                }
            }
        }
    }
    assert!(checked > 4*4*300*3);
}
/// Layout measures a justified line with kerning across each space but places
/// the words apart, so a space pair would push the line past the margin.
#[test]
fn no_font_kerns_against_the_space() {
    let codepoints=(32u32..127).chain(kReaderExtraCodepoints.iter().map(|&c| u32::from(c))).chain(kReaderAddedCodepoints.iter().map(|&c| u32::from(c)));
    for font in ReadingFont::ALL {
        let mut atlas = ReaderAtlas::new(font);
        for cp in codepoints.clone() { for style in 0u8..4 {
            assert_eq!((atlas.kerning(32,cp,30,style),atlas.kerning(cp,32,30,style)),(0,0),"{font:?} U+{cp:04X}");
        }}
    }
}
#[test]
fn shipped_catalog_contains_only_the_reading_serif() {
    assert!(curated::ids().eq(["newt-reading-serif"]));
}

#[test]
fn lexend_layout_identity_binds_the_native_initials() {
    assert_eq!(identity(ReadingFont::Lexend), 0x84ec8468);
    assert_eq!(*layout_digest(ReadingFont::Lexend), [
        0x84, 0xec, 0x84, 0x68, 0x83, 0x39, 0x41, 0xb0,
        0x45, 0x23, 0x0d, 0xe9, 0x68, 0xd3, 0x7b, 0xda,
        0xf3, 0x6b, 0x11, 0xf6, 0xa7, 0xe8, 0x77, 0xe7,
        0x30, 0x8a, 0xe4, 0x79, 0x56, 0x23, 0x77, 0xbd,
    ]);
    assert_ne!(layout_digest(ReadingFont::Serif), layout_digest(ReadingFont::Lexend));
    assert_ne!(picture_digest(ReadingFont::Serif), picture_digest(ReadingFont::Lexend));
}

#[test]
fn non_latin_glyphs_resample_at_native_sizes() {
    let f=ReaderAtlas::default(); let mut frame=[0u8;52272];
    f.draw(&mut frame,Geometry::reader(false),100,200,0x2192,22,0).unwrap();
    assert!(frame.iter().any(|&b| b != 0));
}
#[test]
fn ink_extents_matches_draw_for_every_atlas_glyph() {
    let mut f = ReaderAtlas::default();
    assert_eq!(f.ink_extents(0x01d9, 75, 0), Some((80, 0))); // Ǚ: top bearing 32 at 30 px -> 80 px
    assert_eq!(f.ink_extents(0x210a, 75, 0), Some((28, 30))); // ℊ: height 23, top 11 -> 58 - 28 = 30 px
    assert_eq!(f.ink_extents(b'g' as u32, 75, 0), Some((40, 18)));
    assert_eq!(f.ink_extents(b'_' as u32, 75, 0), Some((0, 13)));
    for blank in [0x20u32, 0xa0, 0xad, 0x200b, 0xfe0f, 0xfeff] {
        assert_eq!(f.ink_extents(blank, 75, 0), Some((0, 0)), "U+{blank:04X} must report zero ink");
    }
    // Every atlas glyph across all 4 styles agrees with draw() on empty vs non-empty and never overflows.
    for style in 0u8..4 {
        let (fc, ad) = (face(style), added(style));
        for index in 0..COUNT {
            let cp = if index < ASCII {
                index as u32 + 32
            } else if index < LEGACY {
                u32::from(kReaderExtraCodepoints[index - ASCII])
            } else {
                u32::from(kReaderAddedCodepoints[index - LEGACY])
            };
            for px in [22u16, 30, 75] {
                let (above, below) = f.ink_extents(cp, px, style).unwrap();
                let g = shape(ReadingFont::Lexend, fc, ad, style, index, effective_size(px));
                let draws = semantic(ReadingFont::Lexend, fc, ad, cp, style) < 0 && g.width > 0 && g.height > 0;
                assert_eq!(above > 0 || below > 0, draws, "U+{cp:04X} style {style} px {px}");
            }
        }
    }
    // Concrete pixel check: placing Ǚ at margin + above and ℊ at content_bottom - below loses 0 ink bits.
    let geom = Geometry::reader(false);
    let mut center = std::vec![0u8; 52272];
    let mut edge = std::vec![0u8; 52272];
    let bits = |buf: &[u8]| buf.iter().map(|b| b.count_ones()).sum::<u32>();
    for (cp, at_top) in [(0x01d9u32, true), (0x210a, false), (b'g' as u32, false)] {
        let (above, below) = f.ink_extents(cp, 75, 0).unwrap();
        center.fill(0);
        edge.fill(0);
        f.draw(&mut center, geom, 100, 400, cp, 75, 0).unwrap();
        let baseline = if at_top { geom.margin + i32::from(above) } else { geom.content_bottom - i32::from(below) };
        f.draw(&mut edge, geom, 100, baseline, cp, 75, 0).unwrap();
        assert!(bits(&center) > 0);
        assert_eq!(bits(&edge), bits(&center), "U+{cp:04X} clipped at edge baseline {baseline}");
    }
}
#[test]
fn case_tables_cover_every_atlas_bicameral_pair() {
    use newt_core::chapter_layout::case;
    let mut atlas = ReaderAtlas::default();
    let mut checked_upper = 0usize;
    let mut checked_lower = 0usize;
    let all = (32u32..=126)
        .chain(kReaderExtraCodepoints.iter().map(|&c| u32::from(c)))
        .chain(kReaderAddedCodepoints.iter().map(|&c| u32::from(c)));
    for cp in all {
        let ch = char::from_u32(cp).unwrap();
        let mut up = ch.to_uppercase();
        if let (Some(u), None) = (up.next(), up.next()) {
            let ucp = u as u32;
            if ucp != cp && atlas.covers(ucp) {
                assert_eq!(case::to_upper(cp), ucp, "missing to_upper U+{cp:04X} -> U+{ucp:04X}");
                checked_upper += 1;
            }
        }
        let mut lo = ch.to_lowercase();
        if let (Some(l), None) = (lo.next(), lo.next()) {
            let lcp = l as u32;
            if lcp != cp && atlas.covers(lcp) {
                assert_eq!(case::to_lower(cp), lcp, "missing to_lower U+{cp:04X} -> U+{lcp:04X}");
                checked_lower += 1;
            }
        }
    }
    assert!(checked_upper >= 510, "expected >= 510 upper atlas pairs, got {checked_upper}");
    assert!(checked_lower >= 500, "expected >= 500 lower atlas pairs, got {checked_lower}");
    assert_eq!(case::to_lower('İ' as u32), 'i' as u32);
    assert_eq!(case::to_upper('ß' as u32), 'ß' as u32);
}
