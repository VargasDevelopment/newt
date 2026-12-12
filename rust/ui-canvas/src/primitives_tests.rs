// SPDX-License-Identifier: MIT
extern crate std;

use std::vec;
use std::vec::Vec;

use crate::primitives::Ray;
use crate::{
    AnnularWedge, CROSSHATCH, FINE_STIPPLE, FULL_TURN, Frame, HATCH_FWD, HATCH_REV, HEIGHT,
    LIGHT_STIPPLE, MAX_LINE_BRUSH, MAX_LINE_COORD, MAX_WEDGE_RADIUS, MAX_WEDGE_RADIUS_SQ,
    MEDIUM_STIPPLE, Pattern, SOLID, UiCanvas, WIDTH,
};

const W: i32 = WIDTH as i32;
const H: i32 = HEIGHT as i32;

fn blank_frame() -> Frame {
    [0u8; crate::FRAME_BYTES]
}

fn pixel_at(frame: &Frame, x: i32, y: i32) -> bool {
    let idx = (y * W + x) as usize;
    (frame[idx / 8] & (0x80u8 >> (x & 7))) != 0
}

fn set_pixel(frame: &mut Frame, x: i32, y: i32, black: bool) {
    let idx = (y * W + x) as usize;
    let bit = 0x80u8 >> (x & 7);
    if black {
        frame[idx / 8] |= bit;
    } else {
        frame[idx / 8] &= !bit;
    }
}

fn ink_coords(frame: &Frame, x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            if pixel_at(frame, x, y) {
                out.push((x, y));
            }
        }
    }
    out
}

fn ref_bresenham_pixels(
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    brush: u8,
    clip: (i32, i32, i32, i32),
) -> Frame {
    let mut frame = blank_frame();
    if brush == 0 {
        return frame;
    }
    let w = i32::from(brush.min(MAX_LINE_BRUSH));
    let half = w / 2;
    let (cl, ct, cr, cb) = clip;
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = (x1 - x0).signum();
    let sy = (y1 - y0).signum();
    let mut err = dx + dy;
    let (mut x, mut y) = (x0, y0);
    loop {
        for yy in (y - half).max(ct)..(y - half + w).min(cb) {
            for xx in (x - half).max(cl)..(x - half + w).min(cr) {
                set_pixel(&mut frame, xx, yy, true);
            }
        }
        if (x, y) == (x1, y1) {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
    frame
}

fn ref_convex_wedge_mask(
    cx: i32,
    cy: i32,
    inner_r2: u32,
    outer_r2: u32,
    s: Ray,
    t: Ray,
    clip: (i32, i32, i32, i32),
    pattern: &Pattern,
) -> Frame {
    let mut frame = blank_frame();
    let (cl, ct, cr, cb) = clip;
    let ro = ((outer_r2 as f64).sqrt().ceil() as i32).min(256);
    for dy in -ro..=ro {
        let py = cy + dy;
        if py < ct || py >= cb {
            continue;
        }
        for dx in -ro..=ro {
            let px = cx + dx;
            if px < cl || px >= cr {
                continue;
            }
            let r2 = (dx * dx + dy * dy) as u32;
            if r2 < inner_r2 || r2 >= outer_r2 {
                continue;
            }
            let c1 = i64::from(s.x) * i64::from(dy) - i64::from(s.y) * i64::from(dx);
            let c2 = i64::from(dx) * i64::from(t.y) - i64::from(dy) * i64::from(t.x);
            if c1 >= 0 && c2 > 0 && pattern.ink_at(px, py) {
                set_pixel(&mut frame, px, py, true);
            }
        }
    }
    frame
}

fn expected_tile_ink(tile: [u8; 8], x: i32, y: i32) -> bool {
    let row = tile[y.rem_euclid(8) as usize];
    (row & (0x80u8 >> x.rem_euclid(8))) != 0
}

fn verify_span_phase_and_clip<F>(mut draw_span: F) -> Result<(), &'static str>
where
    F: FnMut(&mut UiCanvas<'_>, i32, i32, i32, &Pattern),
{
    let patterns = [
        SOLID,
        FINE_STIPPLE,
        LIGHT_STIPPLE,
        MEDIUM_STIPPLE,
        HATCH_FWD,
        HATCH_REV,
        CROSSHATCH,
    ];
    for pattern in patterns {
        for clip_x in 3..13 {
            for clip_y in 2..10 {
                let clip_w = 29;
                let clip_h = 11;
                let mut frame = blank_frame();
                {
                    let mut canvas = UiCanvas::portrait(Some(&mut frame));
                    canvas.clip(clip_x, clip_y, clip_w, clip_h);
                    for y in (clip_y - 2)..(clip_y + clip_h + 2) {
                        draw_span(&mut canvas, y, clip_x - 5, clip_x + clip_w + 7, &pattern);
                    }
                }
                for y in 0..32 {
                    for x in 0..56 {
                        let in_clip = x >= clip_x
                            && x < clip_x + clip_w
                            && y >= clip_y
                            && y < clip_y + clip_h;
                        let expected = in_clip && expected_tile_ink(pattern.0, x, y);
                        let got = pixel_at(&frame, x, y);
                        if !in_clip && got {
                            return Err("ink bled outside clip");
                        }
                        if in_clip && got != expected {
                            return Err("pattern phase did not stay panel-aligned");
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn verify_annulus_partition<F>(
    cx: i32,
    cy: i32,
    inner_r2: u32,
    outer_r2: u32,
    sectors: &[(u16, u32)],
    mut draw_sector: F,
) -> Result<(), &'static str>
where
    F: FnMut(&mut UiCanvas<'_>, AnnularWedge),
{
    let ro = ((outer_r2 as f64).sqrt().ceil() as i32) + 2;
    let x0 = (cx - ro).max(0);
    let y0 = (cy - ro).max(0);
    let x1 = (cx + ro + 1).min(W);
    let y1 = (cy + ro + 1).min(H);
    let width = (x1 - x0) as usize;
    let height = (y1 - y0) as usize;
    let mut hits = vec![0u8; width * height];

    for &(start, sweep) in sectors {
        let Some(wedge) = AnnularWedge::new(cx, cy, inner_r2, outer_r2, start, sweep) else {
            return Err("valid sector rejected");
        };
        let mut frame = blank_frame();
        {
            let mut canvas = UiCanvas::portrait(Some(&mut frame));
            draw_sector(&mut canvas, wedge);
        }
        for y in y0..y1 {
            for x in x0..x1 {
                if pixel_at(&frame, x, y) {
                    let idx = ((y - y0) as usize) * width + ((x - x0) as usize);
                    hits[idx] = hits[idx].saturating_add(1);
                }
            }
        }
    }

    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x - cx;
            let dy = y - cy;
            let r2 = (dx * dx + dy * dy) as u32;
            let idx = ((y - y0) as usize) * width + ((x - x0) as usize);
            let inside = r2 >= inner_r2 && r2 < outer_r2 && (dx != 0 || dy != 0);
            if inside && hits[idx] == 0 {
                return Err("annulus pixel missed by partition");
            }
            if inside && hits[idx] > 1 {
                return Err("annulus pixel painted by multiple sectors");
            }
            if !inside && hits[idx] != 0 {
                return Err("pixel outside annulus painted");
            }
        }
    }
    Ok(())
}

#[test]
fn pattern_tiles_match_spec_bitmaps_and_negative_phase() {
    assert_eq!(SOLID.0, [0xFF; 8]);
    assert_eq!(FINE_STIPPLE.0, [0x88, 0x00, 0x22, 0x00, 0x88, 0x00, 0x22, 0x00]);
    assert_eq!(LIGHT_STIPPLE.0, [0xAA, 0x00, 0xAA, 0x00, 0xAA, 0x00, 0xAA, 0x00]);
    assert_eq!(MEDIUM_STIPPLE.0, [0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA, 0x55, 0xAA]);
    assert_eq!(HATCH_FWD.0, [0x11, 0x22, 0x44, 0x88, 0x11, 0x22, 0x44, 0x88]);
    assert_eq!(HATCH_REV.0, [0x88, 0x44, 0x22, 0x11, 0x88, 0x44, 0x22, 0x11]);
    assert_eq!(CROSSHATCH.0, [0x80, 0x41, 0x22, 0x14, 0x08, 0x14, 0x22, 0x41]);

    // Exact bit counts over an 8x8 tile.
    let bits = |p: Pattern| p.0.iter().map(|b| b.count_ones()).sum::<u32>();
    assert_eq!(bits(SOLID), 64);
    assert_eq!(bits(FINE_STIPPLE), 8);
    assert_eq!(bits(LIGHT_STIPPLE), 16);
    assert_eq!(bits(MEDIUM_STIPPLE), 32);
    assert_eq!(bits(HATCH_FWD), 16);
    assert_eq!(bits(HATCH_REV), 16);
    assert_eq!(bits(CROSSHATCH), 14);

    // Negative and positive coordinates match independent Euclidean mod-8 tile lookup across all 8 rows.
    for y in -16..16 {
        for x in -16..16 {
            assert_eq!(
                CROSSHATCH.ink_at(x, y),
                expected_tile_ink(CROSSHATCH.0, x, y),
                "CROSSHATCH phase mismatch at ({x},{y})"
            );
        }
    }
    assert_eq!(
        CROSSHATCH.ink_at(i32::MIN, i32::MIN),
        expected_tile_ink(CROSSHATCH.0, 0, 0)
    );
}

#[test]
fn span_clip_boundaries_mask_phase_and_split_invariance() {
    assert_eq!(
        verify_span_phase_and_clip(|c, y, x0, x1, p| c.span(y, x0, x1, p)),
        Ok(())
    );

    // Splitting a span across arbitrary seams produces identical pixels to one span.
    let mut whole = blank_frame();
    let mut split = blank_frame();
    {
        let mut c1 = UiCanvas::portrait(Some(&mut whole));
        c1.clip(11, 13, 37, 17);
        for y in 10..35 {
            c1.span(y, 0, 80, &CROSSHATCH);
        }
    }
    {
        let mut c2 = UiCanvas::portrait(Some(&mut split));
        c2.clip(11, 13, 37, 17);
        for y in 10..35 {
            c2.span(y, 0, 19, &CROSSHATCH);
            c2.span(y, 19, 31, &CROSSHATCH);
            c2.span(y, 31, 80, &CROSSHATCH);
        }
    }
    assert_eq!(whole, split);

    // Paper bits (0 in pattern) leave pre-existing black ink untouched.
    let mut frame = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut frame));
        canvas.pixel(1, 0, true);
        canvas.span(0, 0, 8, &FINE_STIPPLE);
    }
    assert!(pixel_at(&frame, 0, 0)); // bit 7 of 0x88
    assert!(pixel_at(&frame, 1, 0)); // pre-existing ink preserved

    // Empty ranges, extreme coordinates, and frame-less canvas never panic.
    let mut empty = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut empty));
        canvas.span(10, 20, 20, &SOLID);
        canvas.span(10, 30, 10, &SOLID);
        canvas.span(-1, 0, 50, &SOLID);
        canvas.span(H, 0, 50, &SOLID);
        canvas.span(i32::MIN, i32::MIN, i32::MAX, &SOLID);
        canvas.span(i32::MAX, i32::MIN, i32::MAX, &SOLID);
    }
    assert_eq!(empty, blank_frame());

    let mut dry = UiCanvas::portrait(None);
    dry.span(10, 0, 50, &MEDIUM_STIPPLE);
}

#[test]
fn span_negative_controls_catch_phase_drift_and_clip_bleed() {
    // Control 1: clip-relative phase `(x - left) & 7` must fail phase invariance.
    let phase_drift = verify_span_phase_and_clip(|c, y, x0, x1, p| {
        let clip = c.clip_rect();
        if y < clip.top || y >= clip.bottom {
            return;
        }
        let left = x0.max(clip.left);
        let right = x1.min(clip.right);
        let mask = p.row(y);
        for x in left..right {
            if (mask & (0x80u8 >> ((x - left) & 7))) != 0 {
                c.pixel(x, y, true);
            }
        }
    });
    assert_eq!(phase_drift, Err("pattern phase did not stay panel-aligned"));

    // Control 2: unclipped span writing past the clip boundary must fail.
    let clip_bleed = verify_span_phase_and_clip(|c, y, x0, x1, p| {
        c.clip(0, 0, W, H);
        c.span(y, x0, x1, p);
    });
    assert_eq!(clip_bleed, Err("ink bled outside clip"));
}

#[test]
fn line_endpoints_brush_bounds_and_exact_bresenham_parity() {
    // Endpoint inclusion, brush=0 no-op, brush>MAX clamp, and white erasure.
    let mut frame = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut frame));
        canvas.line(10, 10, 20, 10, 0, true);
    }
    assert_eq!(frame, blank_frame());

    let mut at_max = blank_frame();
    let mut over_max = blank_frame();
    {
        let mut c1 = UiCanvas::portrait(Some(&mut at_max));
        c1.line(40, 40, 65, 52, MAX_LINE_BRUSH, true);
        let mut c2 = UiCanvas::portrait(Some(&mut over_max));
        c2.line(40, 40, 65, 52, u8::MAX, true);
    }
    assert_eq!(at_max, over_max);

    // Single-point line includes its endpoint and can erase with black=false.
    let mut dot = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut dot));
        canvas.line(25, 30, 25, 30, 1, true);
    }
    assert_eq!(ink_coords(&dot, 20, 25, 30, 35), vec![(25, 30)]);
    {
        let mut canvas = UiCanvas::portrait(Some(&mut dot));
        canvas.line(25, 30, 25, 30, 1, false);
    }
    assert_eq!(dot, blank_frame());

    // Independent hand-computed Bresenham pixel lists (shallow, steep, and reversed).
    let mut shallow = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut shallow));
        canvas.line(2, 3, 7, 5, 1, true);
    }
    assert_eq!(
        ink_coords(&shallow, 0, 0, 10, 10),
        vec![(2, 3), (3, 3), (4, 4), (5, 4), (6, 5), (7, 5)]
    );

    let mut steep = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut steep));
        canvas.line(4, 1, 6, 6, 1, true);
    }
    assert_eq!(
        ink_coords(&steep, 0, 0, 10, 10),
        vec![(4, 1), (4, 2), (5, 3), (5, 4), (6, 5), (6, 6)]
    );

    // Brush-margin grazing along all four clip edges: line centers sit outside the clip,
    // while the 5x5 square brush (half=2, tail=2) still reaches 1 px inside each edge.
    for (p0, p1, expected_pixel) in [
        ((51, 25), (60, 25), (49, 25)), // right edge: x_min=51, brush reaches 51-2=49
        ((8, 25), (0, 25), (10, 25)),   // left edge: x_max=8, brush reaches 8+2=10
        ((25, 51), (25, 60), (25, 49)), // bottom edge: y_min=51, brush reaches 51-2=49
        ((25, 8), (25, 0), (25, 10)),   // top edge: y_max=8, brush reaches 8+2=10
    ] {
        let mut graze = blank_frame();
        {
            let mut canvas = UiCanvas::portrait(Some(&mut graze));
            canvas.clip(10, 10, 40, 40);
            canvas.line(p0.0, p0.1, p1.0, p1.1, 5, true);
        }
        assert!(
            pixel_at(&graze, expected_pixel.0, expected_pixel.1),
            "brush grazing {p0:?}->{p1:?} missed {expected_pixel:?}"
        );
    }

    // Exact bit-for-bit parity against naive Bresenham across slopes, directions, brushes, and clips.
    let cases = [
        ((5, 5), (45, 5)),
        ((45, 5), (5, 5)),
        ((12, 3), (12, 49)),
        ((12, 49), (12, 3)),
        ((2, 2), (42, 42)),
        ((42, 42), (2, 2)),
        ((42, 2), (2, 42)),
        ((2, 42), (42, 2)),
        ((-15, 7), (60, 29)),
        ((60, 29), (-15, 7)),
        ((17, -20), (31, 75)),
        ((31, 75), (17, -20)),
        ((-10, -10), (70, 53)),
        ((70, 53), (-10, -10)),
    ];
    let clips = [(0, 0, 64, 64), (10, 8, 40, 45), (20, 20, 25, 25)];
    for &clip in &clips {
        for brush in [1u8, 2, 3, 5] {
            for &((x0, y0), (x1, y1)) in &cases {
                let mut got = blank_frame();
                {
                    let mut canvas = UiCanvas::portrait(Some(&mut got));
                    canvas.clip(clip.0, clip.1, clip.2 - clip.0, clip.3 - clip.1);
                    canvas.line(x0, y0, x1, y1, brush, true);
                }
                let expected = ref_bresenham_pixels(x0, y0, x1, y1, brush, clip);
                assert_eq!(
                    got, expected,
                    "Bresenham mismatch for ({x0},{y0})->({x1},{y1}) brush={brush} clip={clip:?}"
                );
            }
        }
    }

    // Boundary coordinates at +/-MAX_LINE_COORD clip cleanly; out-of-range i32::MIN/MAX
    // are rejected cleanly with zero overflow or panic.
    let mut boundary = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut boundary));
        canvas.clip(10, 10, 20, 20);
        // Diagonal y = x across [-MAX_LINE_COORD, MAX_LINE_COORD] passes through (10,10)..=(29,29).
        canvas.line(
            -MAX_LINE_COORD,
            -MAX_LINE_COORD,
            MAX_LINE_COORD,
            MAX_LINE_COORD,
            1,
            true,
        );
    }
    let expected_diag: Vec<(i32, i32)> = (10..30).map(|i| (i, i)).collect();
    assert_eq!(ink_coords(&boundary, 0, 0, 40, 40), expected_diag);

    // Out-of-range coordinates: test each endpoint coordinate independently (both signs)
    // while the other three coordinates sit inside the clip, proving no single guard is skippable.
    let mut offscreen = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut offscreen));
        canvas.clip(10, 10, 20, 20);
        for &(x0, y0, x1, y1) in &[
            (MAX_LINE_COORD + 1, 15, 20, 15),
            (-MAX_LINE_COORD - 1, 15, 20, 15),
            (15, MAX_LINE_COORD + 1, 15, 20),
            (15, -MAX_LINE_COORD - 1, 15, 20),
            (15, 15, MAX_LINE_COORD + 1, 15),
            (15, 15, -MAX_LINE_COORD - 1, 15),
            (15, 15, 15, MAX_LINE_COORD + 1),
            (15, 15, 15, -MAX_LINE_COORD - 1),
            (i32::MIN, 15, 15, 15),
            (15, i32::MAX, 15, 15),
            (15, 15, i32::MAX, 15),
            (15, 15, 15, i32::MIN),
        ] {
            canvas.line(x0, y0, x1, y1, 1, true);
        }
    }
    assert_eq!(offscreen, blank_frame());
}

#[test]
fn wedge_constructor_rejects_empty_inverted_and_oversized_inputs() {
    // Empty sweep and over-full sweep rejected.
    assert!(AnnularWedge::new(100, 100, 100, 400, 0, 0).is_none());
    assert!(AnnularWedge::new(100, 100, 100, 400, 0, FULL_TURN + 1).is_none());

    // Equal and inverted radii rejected.
    assert!(AnnularWedge::new(100, 100, 0, 0, 0, 1000).is_none());
    assert!(AnnularWedge::new(100, 100, 400, 400, 0, 1000).is_none());
    assert!(AnnularWedge::new(100, 100, 500, 400, 0, 1000).is_none());
    assert!(AnnularWedge::from_radii(100, 100, 20, 20, 0, 1000).is_none());
    assert!(AnnularWedge::from_radii(100, 100, 30, 20, 0, 1000).is_none());

    // Oversized radius (> 255 px) rejected.
    assert!(AnnularWedge::new(100, 100, 0, MAX_WEDGE_RADIUS_SQ + 1, 0, 1000).is_none());
    assert!(AnnularWedge::from_radii(100, 100, 0, MAX_WEDGE_RADIUS + 1, 0, 1000).is_none());

    // Valid edge cases accepted.
    let tiny = AnnularWedge::new(10, 20, 0, 1, 0, 1);
    assert!(tiny.is_some());
    let max_full = AnnularWedge::from_radii(260, 300, 0, MAX_WEDGE_RADIUS, 65_535, FULL_TURN);
    assert!(max_full.is_some());
    if let Some(w) = max_full {
        assert_eq!((w.cx, w.cy), (260, 300));
        assert_eq!((w.inner_r2, w.outer_r2), (0, MAX_WEDGE_RADIUS_SQ));
        assert_eq!((w.start_turn, w.sweep), (65_535, FULL_TURN));
    }
}

#[test]
fn wedge_cordic_rays_and_all_sweep_regimes_match_reference() {
    // Exact cardinal Q14 rays.
    assert_eq!(Ray::from_turn(0), Ray { x: 0, y: -16_384 });
    assert_eq!(Ray::from_turn(16_384), Ray { x: 16_384, y: 0 });
    assert_eq!(Ray::from_turn(32_768), Ray { x: 0, y: 16_384 });
    assert_eq!(Ray::from_turn(49_152), Ray { x: -16_384, y: 0 });

    // Independent host-math verification across all 65,536 turns:
    // 1. Q14 angle matches atan2 within <= 1 turn unit and |v| stays within 16,384 +/- 1.
    // 2. Adjacent rays never step backwards: cross(r[k], r[k + 1]) >= 0.
    // 3. Every 32,766-turn sweep has strictly positive cross product (enforcing MAX_CONVEX_SWEEP).
    let rays: Vec<Ray> = (0u32..FULL_TURN).map(|t| Ray::from_turn(t as u16)).collect();
    for t in 0usize..16_384 {
        let r0 = rays[t];
        let r1 = rays[t + 16_384];
        let r2 = rays[t + 32_768];
        let r3 = rays[t + 49_152];
        assert_eq!(r1, Ray { x: -r0.y, y: r0.x });
        assert_eq!(r2, Ray { x: -r0.x, y: -r0.y });
        assert_eq!(r3, Ray { x: r0.y, y: -r0.x });
    }
    let full_f = FULL_TURN as f64;
    for k in 0usize..FULL_TURN as usize {
        let r = rays[k];
        let len_sq = i64::from(r.x) * i64::from(r.x) + i64::from(r.y) * i64::from(r.y);
        assert!(
            (16_383i64 * 16_383..=16_385 * 16_385).contains(&len_sq),
            "turn {k}: len_sq={len_sq}"
        );
        let mut angle = f64::from(r.x).atan2(f64::from(-r.y));
        if angle < 0.0 {
            angle += core::f64::consts::TAU;
        }
        let got_turn = angle * full_f / core::f64::consts::TAU;
        let diff = (got_turn - (k as f64)).abs();
        let err_turns = diff.min(full_f - diff);
        assert!(
            err_turns <= 1.0,
            "turn {k}: CORDIC angle error {err_turns} turns exceeds 1.0"
        );

        let next = rays[(k + 1) & 0xFFFF];
        let step_cross = i64::from(r.x) * i64::from(next.y) - i64::from(r.y) * i64::from(next.x);
        assert!(step_cross >= 0, "turn {k}: backwards ray step {step_cross}");

        let max_convex = rays[(k + 32_766) & 0xFFFF];
        let convex_cross =
            i64::from(r.x) * i64::from(max_convex.y) - i64::from(r.y) * i64::from(max_convex.x);
        assert!(
            convex_cross > 0,
            "turn {k}: MAX_CONVEX_SWEEP cross product {convex_cross} not positive"
        );
    }

    // Convex wedges across quadrants, zero inner radius, narrow bands, and a clip that cuts
    // through the r=39 disk on all four sides match the independent full-plane reference.
    let cx = 120;
    let cy = 140;
    let clip = (95, 115, 150, 165);
    for &(inner_r2, outer_r2) in &[(0u32, 1u32), (0, 25), (0, 1_600), (900, 1_600), (1_550, 1_600)] {
        for &start in &[0u16, 1_158, 8_192, 16_384, 32_768, 49_152, 58_000] {
            for &sweep in &[1u32, 2, 1_856, 16_384, 32_766] {
                let wedge = AnnularWedge::new(cx, cy, inner_r2, outer_r2, start, sweep)
                    .expect("test parameters are valid");
                let mut got = blank_frame();
                {
                    let mut canvas = UiCanvas::portrait(Some(&mut got));
                    canvas.clip(clip.0, clip.1, clip.2 - clip.0, clip.3 - clip.1);
                    canvas.annular_wedge(wedge, Some(&CROSSHATCH));
                }
                let s = Ray::from_turn(start);
                let t = Ray::from_turn(start.wrapping_add(sweep as u16));
                let expected =
                    ref_convex_wedge_mask(cx, cy, inner_r2, outer_r2, s, t, clip, &CROSSHATCH);
                assert_eq!(
                    got, expected,
                    "wedge mismatch inner2={inner_r2} outer2={outer_r2} start={start} sweep={sweep}"
                );
            }
        }
    }

    // Large-radius (r=255) upper-hemisphere wedges match the full-plane reference.
    for &(start, sweep) in &[(4_000u16, 6_000u32), (55_000, 6_000)] {
        let wedge = AnnularWedge::new(264, 396, 100 * 100, MAX_WEDGE_RADIUS_SQ, start, sweep)
            .expect("valid r=255 convex wedge");
        let mut got = blank_frame();
        {
            let mut canvas = UiCanvas::portrait(Some(&mut got));
            canvas.annular_wedge(wedge, None);
        }
        let s = Ray::from_turn(start);
        let t = Ray::from_turn(start.wrapping_add(sweep as u16));
        let expected =
            ref_convex_wedge_mask(264, 396, 100 * 100, MAX_WEDGE_RADIUS_SQ, s, t, (0, 0, W, H), &SOLID);
        assert_eq!(got, expected, "r=255 arc_lo parity mismatch start={start}");
    }

    // Full disk with inner_r2 = 0, outer_r2 = 1 paints only the center pixel.
    let mut single = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut single));
        let disk = AnnularWedge::new(50, 60, 0, 1, 0, FULL_TURN).expect("valid full disk");
        canvas.annular_wedge(disk, None);
    }
    assert_eq!(ink_coords(&single, 48, 58, 53, 63), vec![(50, 60)]);

    // Partial wedge with inner_r2 = 0 excludes the undefined center pixel.
    let mut partial = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut partial));
        let wedge = AnnularWedge::new(50, 60, 0, 1, 0, 16_384).expect("valid partial disk");
        canvas.annular_wedge(wedge, None);
    }
    assert_eq!(partial, blank_frame());

    // Exact-edge off-clip wedge centers (outer_r2 = 39^2 + 1 -> ro = 39) where only the single
    // tangent pixel falls inside clip [20, 120) x [20, 120), plus 1 px farther out -> empty.
    for (cx, cy, expected_pixel, far_cx, far_cy) in [
        (20 - 39, 70, (20, 70), 20 - 40, 70),    // left edge: cx == clip.left - ro
        (119 + 39, 70, (119, 70), 120 + 39, 70), // right edge: cx == clip.right - 1 + ro
        (70, 20 - 39, (70, 20), 70, 20 - 40),    // top edge: cy == clip.top - ro
        (70, 119 + 39, (70, 119), 70, 120 + 39), // bottom edge: cy == clip.bottom - 1 + ro
    ] {
        let mut clipped = blank_frame();
        {
            let mut canvas = UiCanvas::portrait(Some(&mut clipped));
            canvas.clip(20, 20, 100, 100);
            let disk = AnnularWedge::new(cx, cy, 0, 39 * 39 + 1, 0, FULL_TURN).expect("valid");
            canvas.annular_wedge(disk, None);
        }
        assert_eq!(
            ink_coords(&clipped, 0, 0, 140, 140),
            vec![expected_pixel],
            "exact-edge off-clip wedge center ({cx},{cy}) mismatch"
        );

        let mut missed = blank_frame();
        {
            let mut canvas = UiCanvas::portrait(Some(&mut missed));
            canvas.clip(20, 20, 100, 100);
            let disk = AnnularWedge::new(far_cx, far_cy, 0, 39 * 39 + 1, 0, FULL_TURN)
                .expect("valid");
            canvas.annular_wedge(disk, None);
        }
        assert_eq!(missed, blank_frame());
    }

    // Extreme off-screen centers tested one axis/sign at a time (with the other axis inside clip)
    // so every single early-rejection guard is independently exercised without overflow.
    let mut max_frame = blank_frame();
    {
        let mut canvas = UiCanvas::portrait(Some(&mut max_frame));
        canvas.clip(10, 10, 30, 30);
        for &(cx, cy, sweep) in &[
            (i32::MIN, 20, FULL_TURN),
            (i32::MAX, 20, FULL_TURN),
            (20, i32::MIN, FULL_TURN),
            (20, i32::MAX, FULL_TURN),
            (i32::MIN, 20, 45_000),
            (i32::MAX, 20, 45_000),
            (20, i32::MIN, 45_000),
            (20, i32::MAX, 45_000),
        ] {
            let far = AnnularWedge::from_radii(cx, cy, 0, MAX_WEDGE_RADIUS, 12_345, sweep)
                .expect("valid max wedge");
            canvas.annular_wedge(far, Some(&LIGHT_STIPPLE));
        }
    }
    assert_eq!(max_frame, blank_frame());
}

#[test]
fn wedge_donut_partitions_cover_annulus_exactly_once_across_splits_and_wrap() {
    let cx = 264;
    let cy = 360;
    let inner_r2 = 56 * 56;
    let outer_r2 = 100 * 100;

    // 1. Spec Habits donut: 135, 105, 390, 90 min (67.5, 52.5, 195, 45 deg), including >180 deg split.
    let habits: [(u16, u32); 4] = [
        (0, 12_288),
        (12_288, 9_557),
        (21_845, 35_499),
        (57_344, 8_192),
    ];
    assert_eq!(
        verify_annulus_partition(cx, cy, inner_r2, outer_r2, &habits, |c, w| {
            c.annular_wedge(w, None)
        }),
        Ok(())
    );

    // 2. Exact 180-degree half-turn split at noon and at an oblique angle.
    assert_eq!(
        verify_annulus_partition(
            cx,
            cy,
            inner_r2,
            outer_r2,
            &[(0, 32_768), (32_768, 32_768)],
            |c, w| c.annular_wedge(w, None)
        ),
        Ok(())
    );
    assert_eq!(
        verify_annulus_partition(
            cx,
            cy,
            inner_r2,
            outer_r2,
            &[(7_777, 32_768), (40_545, 32_768)],
            |c, w| c.annular_wedge(w, None)
        ),
        Ok(())
    );

    // 3. Lattice-hitting antiparallel Q14 turn (start=3630, sweep=32767) plus complement (32769):
    //    ray(3630) lies along (37, -102), hitting pixels at radius ~108.5 and ~217 inside r=255.
    assert_eq!(
        verify_annulus_partition(
            264,
            396,
            80 * 80,
            MAX_WEDGE_RADIUS_SQ,
            &[(3_630, 32_767), (36_397, 32_769)],
            |c, w| c.annular_wedge(w, None)
        ),
        Ok(())
    );

    // 4. Colliding 1-turn slice (start=1158, sweep=1) plus 65,535-turn complement (3-way split).
    assert_eq!(
        verify_annulus_partition(
            cx,
            cy,
            inner_r2,
            outer_r2,
            &[(1_158, 1), (1_159, 65_535)],
            |c, w| c.annular_wedge(w, None)
        ),
        Ok(())
    );

    // 5. Wrap-around across noon with 3 uneven sectors.
    assert_eq!(
        verify_annulus_partition(
            cx,
            cy,
            inner_r2,
            outer_r2,
            &[(58_000, 15_000), (7_464, 40_000), (47_464, 10_536)],
            |c, w| c.annular_wedge(w, None)
        ),
        Ok(())
    );

    // 6. Full-turn annulus (both solid and patterned) matches an independent squared-distance
    //    oracle across both radius boundaries and preserves panel-aligned pattern phase across clips.
    let mut full = blank_frame();
    let mut patterned = blank_frame();
    let clip = (200, 290, 110, 125);
    {
        let mut c1 = UiCanvas::portrait(Some(&mut full));
        c1.clip(clip.0, clip.1, clip.2, clip.3);
        let w = AnnularWedge::new(cx, cy, inner_r2, outer_r2, 0, FULL_TURN).expect("valid");
        c1.annular_wedge(w, None);
    }
    {
        let mut c2 = UiCanvas::portrait(Some(&mut patterned));
        c2.clip(clip.0, clip.1, clip.2, clip.3);
        let w = AnnularWedge::new(cx, cy, inner_r2, outer_r2, 0, FULL_TURN).expect("valid");
        c2.annular_wedge(w, Some(&HATCH_FWD));
    }
    for y in 250..470 {
        for x in 150..375 {
            let in_clip =
                x >= clip.0 && x < clip.0 + clip.2 && y >= clip.1 && y < clip.1 + clip.3;
            let dx = x - cx;
            let dy = y - cy;
            let r2 = (dx * dx + dy * dy) as u32;
            let in_annulus = r2 >= inner_r2 && r2 < outer_r2;
            let expected_solid = in_clip && in_annulus;
            let expected_pat = expected_solid && expected_tile_ink(HATCH_FWD.0, x, y);
            assert_eq!(pixel_at(&full, x, y), expected_solid, "solid at ({x},{y})");
            assert_eq!(
                pixel_at(&patterned, x, y),
                expected_pat,
                "patterned at ({x},{y})"
            );
        }
    }
}

#[test]
fn wedge_negative_controls_catch_unsplit_half_turn_and_reflex_arc() {
    let cx = 200;
    let cy = 200;
    let inner_r2 = 20 * 20;
    let outer_r2 = 40 * 40;

    // Control 1: naive single convex pass on exact 180-degree half-turn drops the start ray.
    let unsplit_half = verify_annulus_partition(
        cx,
        cy,
        inner_r2,
        outer_r2,
        &[(0, 32_768), (32_768, 32_768)],
        |c, w| {
            let s = Ray::from_turn(w.start_turn);
            let t = Ray::from_turn(w.start_turn.wrapping_add(w.sweep as u16));
            let mask = ref_convex_wedge_mask(
                w.cx,
                w.cy,
                w.inner_r2,
                w.outer_r2,
                s,
                t,
                (0, 0, W, H),
                &SOLID,
            );
            for y in 155..245 {
                for x in 155..245 {
                    if pixel_at(&mask, x, y) {
                        c.pixel(x, y, true);
                    }
                }
            }
        },
    );
    assert_eq!(unsplit_half, Err("annulus pixel missed by partition"));

    // Control 2: naive single convex pass on >180-degree reflex sector drops the reflex arc.
    let unsplit_reflex = verify_annulus_partition(
        cx,
        cy,
        inner_r2,
        outer_r2,
        &[(0, 20_000), (20_000, 45_536)],
        |c, w| {
            let s = Ray::from_turn(w.start_turn);
            let t = Ray::from_turn(w.start_turn.wrapping_add(w.sweep as u16));
            let mask = ref_convex_wedge_mask(
                w.cx,
                w.cy,
                w.inner_r2,
                w.outer_r2,
                s,
                t,
                (0, 0, W, H),
                &SOLID,
            );
            for y in 155..245 {
                for x in 155..245 {
                    if pixel_at(&mask, x, y) {
                        c.pixel(x, y, true);
                    }
                }
            }
        },
    );
    assert_eq!(unsplit_reflex, Err("annulus pixel missed by partition"));

    // Control 3: naive single convex pass on lattice-hitting antiparallel turn (start=3630, sweep=32767)
    // drops on-ray pixels when MAX_CONVEX_SWEEP is bypassed.
    let unsplit_antiparallel = verify_annulus_partition(
        264,
        396,
        80 * 80,
        MAX_WEDGE_RADIUS_SQ,
        &[(3_630, 32_767), (36_397, 32_769)],
        |c, w| {
            if w.sweep == 32_767 {
                let s = Ray::from_turn(w.start_turn);
                let t = Ray::from_turn(w.start_turn.wrapping_add(w.sweep as u16));
                let mask = ref_convex_wedge_mask(
                    w.cx,
                    w.cy,
                    w.inner_r2,
                    w.outer_r2,
                    s,
                    t,
                    (0, 0, W, H),
                    &SOLID,
                );
                for y in 140..652 {
                    for x in 8..520 {
                        if pixel_at(&mask, x, y) {
                            c.pixel(x, y, true);
                        }
                    }
                }
            } else {
                c.annular_wedge(w, None);
            }
        },
    );
    assert_eq!(unsplit_antiparallel, Err("annulus pixel missed by partition"));
}
