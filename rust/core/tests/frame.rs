// SPDX-License-Identifier: MIT
//! Rust-only checked boundaries, outside the valid C++ rectangle contract. MIT. See the repository LICENSE.
use newt_core::frame::{self, FRAME_BYTES, Frame, HEIGHT, NATIVE_WIDTH, NativeRegion, WIDTH};
use newt_core::preferences::{self, Orientation, ViewSettings};

#[test]
fn frame_extent_matches_every_reader_orientation() {
    for orientation in Orientation::ALL {
        let geometry = preferences::geometry(ViewSettings {
            orientation,
            ..ViewSettings::default()
        });
        assert_eq!(
            usize::from(geometry.width) * usize::from(geometry.height),
            frame::FRAME_BYTES * 8
        );
        let dimensions = (usize::from(geometry.width), usize::from(geometry.height));
        assert_eq!(
            dimensions,
            if orientation == Orientation::Portrait {
                (frame::WIDTH, frame::HEIGHT)
            } else {
                (frame::NATIVE_WIDTH, frame::NATIVE_HEIGHT)
            }
        );
    }
}

#[test]
fn empty_region_plan_preserves_every_byte() {
    let source = [0xff; frame::FRAME_BYTES];
    let mut native = [0x69; frame::FRAME_BYTES];
    let plan: [NativeRegion; 0] = [];
    assert!(!frame::to_native_selector_regions(
        &source,
        &mut native,
        &plan
    ));
    assert_eq!(native, [0x69; frame::FRAME_BYTES]);
}

#[test]
fn invalid_rectangles_fail_before_writing() {
    let mut native = [0x69; frame::FRAME_BYTES];
    for (left, top, width, height) in [
        (-1, 0, 1, 1),
        (0, -1, 1, 1),
        (0, 0, -1, 1),
        (0, 0, 1, -1),
        (528, 0, 1, 1),
        (0, 792, 1, 1),
        (527, 0, 2, 1),
        (0, 791, 1, 2),
        (529, 0, 0, 0),
        (0, 793, 0, 0),
        (i32::MAX, 0, 1, 1),
        (0, 0, i32::MAX, 1),
        (0, i32::MAX, 1, 1),
        (0, 0, 1, i32::MAX),
        (i32::MIN, 0, 0, 0),
    ] {
        assert!(!frame::fill_native_rect(
            &mut native,
            left,
            top,
            width,
            height
        ));
        assert_eq!(native, [0x69; frame::FRAME_BYTES]);
    }
}

fn pixel(frame: &frame::Frame, index: usize) -> bool {
    frame[index / 8] & (0x80 >> (index % 8)) != 0
}

fn random_frame() -> Frame {
    let mut logical = [0; FRAME_BYTES];
    let mut seed = 0x2545_f491_u32;
    for byte in &mut logical {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *byte = seed as u8;
    }
    logical
}

fn assert_native_conversion(logical: &Frame, pattern: &str) {
    for orientation in Orientation::ALL {
        let mut expected = [0; FRAME_BYTES];
        for target in 0..FRAME_BYTES * 8 {
            let source = match orientation {
                Orientation::Portrait => {
                    let x = target % NATIVE_WIDTH;
                    let y = target / NATIVE_WIDTH;
                    x * WIDTH + (WIDTH - 1 - y)
                }
                Orientation::LandscapeCcw => target,
                Orientation::LandscapeCw => FRAME_BYTES * 8 - 1 - target,
            };
            if pixel(logical, source) {
                expected[target / 8] |= 0x80 >> (target % 8);
            }
        }
        for (convert, polarity) in [
            (frame::to_native_selectors as fn(&Frame, &mut Frame, Orientation), 0x00),
            (frame::to_native_frame, 0xff),
        ] {
            let mut native = [0x69; FRAME_BYTES];
            convert(logical, &mut native, orientation);
            if let Some(at) = native.iter().zip(&expected).position(|(&a, &b)| a != b ^ polarity) {
                assert_eq!(
                    native[at], expected[at] ^ polarity,
                    "{pattern}, {orientation:?}, polarity {polarity:#04x}, byte {at}"
                );
            }
        }
    }
}

// Painters that draw straight into the native frame use this mapping.
#[test]
fn portrait_native_bit_inverts_the_portrait_reference() {
    for target in 0..FRAME_BYTES * 8 {
        let (x, y) = (WIDTH - 1 - target / NATIVE_WIDTH, target % NATIVE_WIDTH);
        assert_eq!(frame::portrait_native_bit(x, y), target, "pixel ({x}, {y})");
    }
}

#[test]
fn native_conversion_matches_reference_for_single_bits() {
    for (x, y) in [(0, 0), (WIDTH - 1, 0), (0, HEIGHT - 1), (WIDTH - 1, HEIGHT - 1)] {
        let mut logical = [0; FRAME_BYTES];
        logical[y * (WIDTH / 8) + x / 8] = 0x80 >> (x % 8);
        assert_native_conversion(&logical, &format!("corner ({x}, {y})"));
    }
    // Adjacent tiles exercise both sides of tile seams. The eight frames
    // cover all 64 positions within a tile, with one set bit per tile.
    let tiles = [(1, 0), (2, 0), (0, 1), (0, 2), (31, 48), (32, 48), (31, 49), (32, 49)];
    for offset_y in 0..8 {
        let mut logical = [0; FRAME_BYTES];
        for (offset_x, (tile_x, tile_y)) in tiles.into_iter().enumerate() {
            let y = tile_y * 8 + offset_y;
            let bit = (offset_x + offset_y) % 8;
            logical[y * (WIDTH / 8) + tile_x] = 0x80 >> bit;
        }
        assert_native_conversion(&logical, &format!("one bit per tile, row {offset_y}"));
    }
}

#[test]
fn native_conversion_matches_reference_for_full_frame_patterns() {
    assert_native_conversion(&[0; FRAME_BYTES], "blank");
    assert_native_conversion(&[0xff; FRAME_BYTES], "dense");
    let sparse = core::array::from_fn(|i| if i % 257 == 0 { 0x81 } else { 0 });
    assert_native_conversion(&sparse, "sparse");
    let checkerboard = core::array::from_fn(|i| if (i / (WIDTH / 8)) % 2 == 0 { 0xaa } else { 0x55 });
    assert_native_conversion(&checkerboard, "checkerboard");
    assert_native_conversion(&random_frame(), "pseudo-random");
}

/// Clockwise landscape is the counterclockwise picture turned half a turn:
/// native raster index i in CCW is index last-i in CW, polarity unchanged.
#[test]
fn clockwise_landscape_is_a_half_turn_of_counterclockwise() {
    let logical = random_frame();
    let (mut ccw, mut cw) = ([0; frame::FRAME_BYTES], [0; frame::FRAME_BYTES]);
    let (mut ccw_gray, mut cw_gray) = ([0; frame::FRAME_BYTES], [0; frame::FRAME_BYTES]);
    frame::to_native_frame(&logical, &mut ccw, Orientation::LandscapeCcw);
    frame::to_native_frame(&logical, &mut cw, Orientation::LandscapeCw);
    frame::to_native_selectors(&logical, &mut ccw_gray, Orientation::LandscapeCcw);
    frame::to_native_selectors(&logical, &mut cw_gray, Orientation::LandscapeCw);
    let last = frame::FRAME_BYTES * 8 - 1;
    for at in 0..=last {
        assert_eq!(pixel(&cw, last - at), pixel(&ccw, at));
        assert_eq!(pixel(&cw_gray, last - at), pixel(&ccw_gray, at));
        assert_eq!(pixel(&ccw_gray, at), pixel(&logical, at), "selectors keep polarity");
    }
    for bytes in [0, 1, 99, frame::FRAME_BYTES] {
        let mut prefix = [0x69; frame::FRAME_BYTES];
        assert!(frame::restore_native_frame_prefix(&logical, &mut prefix, bytes, Orientation::LandscapeCw));
        assert_eq!(prefix[..bytes], cw[..bytes]);
        assert!(prefix[bytes..].iter().all(|&byte| byte == 0x69));
    }
}
