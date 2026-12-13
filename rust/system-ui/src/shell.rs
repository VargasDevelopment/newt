use crate::{
    Action, ButtonSlot, Card, CLOCK_TEXT_BYTES, HitTargetSink, CONTENT_INSET, Frame, Geometry, HEIGHT, HomePlane, SystemBar,
    SystemButtons, TITLE_TOP_OFFSET, UiCanvas, WIDTH, data, format_clock_text,
    layout::{Rail, SHELL, ShellLayout},
};
use core::ffi::CStr;
use newt_ui_canvas::atlas::{self, Face, Stamp};

fn cstr(t: Option<&[u8]>) -> &[u8] {
    let t = t.unwrap_or_default();
    &t[..t.iter().position(|&b| b == 0).unwrap_or(t.len())]
}
/// Frost tone at a screen pixel, white where the raster has none. The same
/// mapping serves both the raster and glyph background blending.
fn base_tone(layout: &ShellLayout, x: i32, y: i32) -> u32 {
    let Some((x, y)) = layout.frost_source(x, y) else {
        return 3;
    };
    let tile = y / 8 * (data::BASE_WIDTH / 8) + x / 8;
    let byte = data::BASE_MAP[tile] as usize * 16 + y % 8 * 2 + x % 8 / 4;
    u32::from((data::BASE_TILES[byte] >> (6 - 2 * (x % 4))) & 3)
}
fn pixel(frame: &mut Frame, plane: HomePlane, x: i32, y: i32, tone: u32) {
    if x < 0 || y < 0 || x >= WIDTH as i32 || y >= HEIGHT as i32 {
        return;
    }
    let at = (y * WIDTH as i32 + x) as usize;
    let bit = 0x80 >> (at % 8);
    let set = match plane {
        HomePlane::Monochrome => tone < 2,
        HomePlane::Lsb => tone & 1 != 0,
        HomePlane::Msb => tone & 2 != 0,
    };
    if set {
        frame[at / 8] |= bit;
    } else {
        frame[at / 8] &= !bit;
    }
}
fn base_rows(
    layout: &ShellLayout,
    frame: &mut Frame,
    plane: HomePlane,
    first: i32,
    end: i32,
    left: usize,
    right: usize,
) {
    if !layout.frost_is_identity {
        // Preserve frozen source pixels; pad the paper with white.
        for y in first..end {
            for x in left * 8..right * 8 {
                pixel(frame, plane, x as i32, y, base_tone(layout, x as i32, y));
            }
        }
        return;
    }
    // Packed selector gather; writes each requested byte exactly once.
    let shift = if plane == HomePlane::Lsb { 0 } else { 1 };
    let gather = |v: u8| ((v >> 3) & 8) | ((v >> 2) & 4) | ((v >> 1) & 2) | (v & 1);
    for y in first..end {
        for x in left..right {
            let source =
                data::BASE_MAP[y as usize / 8 * (data::BASE_WIDTH / 8) + x] as usize * 16 + y as usize % 8 * 2;
            let mut selectors = (gather(data::BASE_TILES[source] >> shift) << 4)
                | gather(data::BASE_TILES[source + 1] >> shift);
            if plane == HomePlane::Monochrome {
                selectors ^= 255;
            }
            frame[y as usize * (WIDTH / 8) + x] = selectors;
        }
    }
}
fn stamp(
    frame: &mut Frame,
    plane: HomePlane,
    s: Stamp,
    ox: i32,
    oy: i32,
    left: i32,
    right: i32,
    background: Option<&ShellLayout>,
) {
    atlas::tones(s, |position, value| {
        if value == 255 {
            return;
        }
        let x = ox + i32::from(s.x) + (position % u32::from(s.w)) as i32;
        let y = oy + i32::from(s.y) + (position / u32::from(s.w)) as i32;
        if x < left || y < 0 || x >= right || y >= HEIGHT as i32 {
            return;
        }
        let bg = background.map_or(3, |layout| base_tone(layout, x, y));
        let gray = bg * 85 * value / 255;
        pixel(frame, plane, x, y, 3.min((gray + 42) / 85));
    });
}
fn fixed_width(text: &[u8], face: Face) -> i32 {
    data::LABELS
        .iter()
        .find(|l| l.face == face as u8 && l.text == text)
        .map_or_else(|| atlas::width64(Some(text), face), |l| l.advance)
}
fn home_text(
    frame: &mut Frame,
    plane: HomePlane,
    x: i32,
    baseline: i32,
    raw: Option<&[u8]>,
    face: Face,
    max_width: i32,
    anchor: u8,
    clip_x: (i32, i32),
    background: Option<&ShellLayout>,
) {
    // Exact HomeCanvas fit buffer, distinct from UiCanvas's 256-byte text buffer.
    let mut text = [0u8; 128];
    let raw = cstr(raw);
    let mut used = raw.len().min(127);
    text[..used].copy_from_slice(&raw[..used]);
    if fixed_width(&text[..used], face) > max_width * 64 {
        while used > 0 {
            used -= 1;
            while used > 0 && text[used] & 0xc0 == 0x80 {
                used -= 1;
            }
            text[used] = 0;
            if fixed_width(&text[..used], face) + fixed_width("…".as_bytes(), face)
                <= max_width * 64
                && used + 4 <= 128
            {
                text[used..used + 3].copy_from_slice("…".as_bytes());
                used += 3;
                break;
            }
        }
        if used == 0 {
            text[..3].copy_from_slice("…".as_bytes());
            used = 3;
        }
    }
    let text = &text[..used];
    let left = 0.max(
        x - if anchor == 2 {
            max_width
        } else if anchor == 1 {
            max_width / 2
        } else {
            0
        },
    );
    let right = (WIDTH as i32).min(left + max_width);
    let (left, right) = (left.max(clip_x.0), right.min(clip_x.1));
    if let Some(l) = data::LABELS
        .iter()
        .find(|l| l.face == face as u8 && l.anchor == anchor && l.text == text)
    {
        stamp(frame, plane, l.stamp, x, baseline, left, right, background);
        return;
    }
    let width = fixed_width(text, face);
    let mut pen = x * 64
        - if anchor == 1 {
            width / 2
        } else if anchor == 2 {
            width
        } else {
            0
        };
    let mut at = 0;
    let mut previous = 0;
    while at < text.len() {
        let cp = atlas::next(text, &mut at);
        pen += atlas::kern(face, previous, cp);
        // Signed division truncates toward zero, including negative pens.
        let snapped = ((pen + 4) / 8) * 8;
        stamp(
            frame,
            plane,
            atlas::glyph(face, cp, ((snapped % 64 + 64) % 64 / 8) as u8).stamp,
            snapped / 64,
            baseline,
            left,
            right,
            background,
        );
        pen += i32::from(atlas::glyph(face, cp, 0).advance);
        previous = cp;
    }
}
/// Status has the source's 48-byte scratch and exact owner-approved copy.
pub fn format_system_status(
    out: &mut [u8; 48],
    radio_on: bool,
    battery_known: bool,
    percent: u16,
) -> &[u8] {
    out.fill(0);
    let word = if radio_on {
        b"Wi-Fi" as &[u8]
    } else {
        b"Offline"
    };
    out[..word.len()].copy_from_slice(word);
    let mut at = word.len();
    let separator = " · ".as_bytes();
    out[at..at + separator.len()].copy_from_slice(separator);
    at += separator.len();
    if battery_known && percent <= 100 {
        if percent == 100 {
            out[at] = b'1';
            at += 1;
        }
        if percent >= 10 {
            out[at] = b'0' + ((percent / 10) % 10) as u8;
            at += 1;
        }
        out[at] = b'0' + (percent % 10) as u8;
        at += 1;
    } else {
        out[at..at + 2].copy_from_slice(b"--");
        at += 2;
    }
    out[at] = b'%';
    &out[..at + 1]
}
fn draw_wordmark(layout: &ShellLayout, frame: &mut Frame, plane: HomePlane) {
    // The wordmark is part of the frost raster, so it moves with it.
    for y in layout.frost_top + 12..layout.frost_top + 40 {
        for x in layout.frost_left + 28..layout.frost_left + 122 {
            pixel(frame, plane, x, y, base_tone(layout, x, y));
        }
    }
}
fn draw_header(layout: &ShellLayout, bar: &SystemBar, plane: HomePlane, frame: &mut Frame) {
    // On non-identity panels (such as A4's inset rounded glass), the X3 frost
    // raster's top edge floats inside the glass and thresholds to a jagged
    // stippled strip in 1-bit monochrome. Paint clean white paper with only the
    // canonical wordmark, clock and status, while keeping X3 byte-identical.
    let background = if !layout.frost_is_identity && plane == HomePlane::Monochrome {
        let end = layout.bar_bottom.clamp(0, HEIGHT as i32) as usize * (WIDTH / 8);
        frame[..end].fill(0);
        draw_wordmark(layout, frame, plane);
        None
    } else {
        base_rows(layout, frame, plane, 0, layout.bar_bottom, 0, WIDTH / 8);
        Some(layout)
    };
    let clock = CStr::from_bytes_until_nul(&bar.clock).unwrap_or(c"--:--");
    let mut formatted = [0; CLOCK_TEXT_BYTES];
    let clock = format_clock_text(Some(clock), bar.format, &mut formatted);
    home_text(
        frame,
        plane,
        layout.clock_x,
        layout.bar_baseline,
        clock.map(CStr::to_bytes),
        Face::R24,
        112,
        1,
        (0, WIDTH as i32),
        background,
    );
    let mut value = [0; 48];
    home_text(
        frame,
        plane,
        layout.status_right,
        layout.bar_baseline,
        Some(format_system_status(
            &mut value,
            bar.radio_on,
            bar.battery_known,
            bar.battery_percent,
        )),
        Face::R21,
        180,
        2,
        (0, WIDTH as i32),
        background,
    );
}
pub fn draw_frosted_system_header(bar: &SystemBar, plane: HomePlane, frame: Option<&mut Frame>) {
    if let Some(frame) = frame {
        draw_header(&SHELL, bar, plane, frame);
    }
}
pub fn draw_frosted_system_base(bar: &SystemBar, plane: HomePlane, frame: Option<&mut Frame>) {
    let Some(frame) = frame else {
        return;
    };
    base_rows(&SHELL, frame, plane, SHELL.bar_bottom, HEIGHT as i32, 0, WIDTH / 8);
    draw_frosted_system_header(bar, plane, Some(frame));
}
pub fn draw_canonical_wordmark(frame: Option<&mut Frame>, plane: HomePlane) {
    if let Some(frame) = frame {
        draw_wordmark(&SHELL, frame, plane);
    }
}
pub fn draw_system_footer(frame: Option<&mut Frame>, buttons: SystemButtons<'_>, plane: HomePlane) {
    draw_footer(frame, buttons, plane, SHELL.rail);
}

fn draw_footer(frame: Option<&mut Frame>, buttons: SystemButtons<'_>, plane: HomePlane, rail: Option<Rail>) {
    let (Some(frame), Some(rail)) = (frame, rail) else {
        return;
    };
    let (top, bottom) = (SHELL.footer_top, SHELL.footer_bottom);
    frame[top as usize * (WIDTH / 8)..bottom as usize * (WIDTH / 8)].fill(
        if plane == HomePlane::Monochrome { 0 } else { 255 },
    );
    for slot in ButtonSlot::ALL {
        let (Some(pill), Some(label)) = (rail.pill(slot), buttons.label_for(slot)) else {
            continue;
        };
        let (left, right) = pill.bytes;
        base_rows(&SHELL, frame, plane, top, bottom, left, right);
        // Keep the setup prompt's full action in the standard button cell.
        let face = if label == b"Choose" { Face::R24 } else { Face::R28 };
        // Frost and glyphs share the same cell, including at a safe inset.
        let clip_x = ((left * 8) as i32, (right * 8) as i32);
        home_text(frame, plane, pill.centre, bottom - 13, Some(label), face, 94, 1, clip_x, Some(&SHELL));
    }
}
pub fn system_footer_shows(frame: Option<&Frame>, slot: usize) -> bool {
    let (Some(frame), Some(rail), Some(&slot)) = (frame, SHELL.rail, ButtonSlot::ALL.get(slot)) else {
        return false;
    };
    let Some(pill) = rail.pill(slot) else {
        return false;
    };
    let (left, right) = pill.bytes;
    (SHELL.footer_top as usize..SHELL.footer_bottom as usize)
        .any(|y| (left..right).any(|byte| frame[y * (WIDTH / 8) + byte] != 0))
}

const BACK_WIDTH: i32 = 80;
const BACK_GAP: i32 = 16;
const BACK_PADDING: i32 = 12;
pub(crate) const BACK_FONT: u32 = 21;

pub(crate) fn draw_page_title(
    canvas: &mut UiCanvas<'_>,
    layout: &ShellLayout,
    title: Option<&[u8]>,
    has_back: bool,
    targets: &mut impl HitTargetSink,
) {
    let mut left = layout.card.x + CONTENT_INSET;
    let mut width = layout.card.width - 2 * CONTENT_INSET;
    let top = layout.card.y + TITLE_TOP_OFFSET;
    if layout.touch_actions && has_back && width >= BACK_WIDTH {
        let back = Card { x: left, y: top, width: BACK_WIDTH, height: 38 };
        canvas.outline(back.x, back.y, back.width, back.height);
        canvas.text(
            back.x + BACK_PADDING, back.y + 6, Some(b"Back"), BACK_FONT, false,
            back.width - 2 * BACK_PADDING, true,
        );
        targets.record(layout.card, back, Action::Back, None);
        left += BACK_WIDTH + BACK_GAP;
        width -= BACK_WIDTH + BACK_GAP;
    }
    if width > 0 {
        canvas.text(left, top, title, 32, true, width, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_device::{A4, A4_CAPS};
    use newt_core::frame::{ButtonSet, FooterPolicy, INPUT_CAPS, InputCaps, Insets, SCREEN, Screen, TouchCaps};

    #[test]
    fn footer_only_paints_supported_button_slots() {
        let mut frame = [0; crate::FRAME_BYTES];
        let layout = ShellLayout::new(SCREEN, InputCaps { buttons: ButtonSet::NEXT, ..INPUT_CAPS });
        let labels = SystemButtons::explicit(Some(b"Back"), Some(b"Select"), Some(b"Up"), Some(b"Down"));
        draw_footer(Some(&mut frame), labels, HomePlane::Monochrome, layout.rail);
        for (slot, expected) in [false, false, false, true].into_iter().enumerate() {
            assert_eq!(system_footer_shows(Some(&frame), slot), expected);
        }

        // With no rail, painting leaves the frame as it found it.
        let before = frame;
        let layout = ShellLayout::new(A4, A4_CAPS);
        draw_footer(Some(&mut frame), labels, HomePlane::Monochrome, layout.rail);
        assert_eq!(frame, before);

        let inset = Screen { safe: Insets { left: 90, ..Insets::ZERO }, ..SCREEN };
        let layout = ShellLayout::new(inset, INPUT_CAPS);
        draw_footer(Some(&mut frame), SystemButtons::back_only(b"Back"), HomePlane::Monochrome, layout.rail);
        let rows = frame[layout.footer_top as usize * (WIDTH / 8)..].chunks_exact(WIDTH / 8);
        assert!(rows.clone().all(|row| row[..12].iter().all(|&byte| byte == 0)));
        assert!(rows.flat_map(|row| &row[12..]).any(|&byte| byte != 0));
    }

    #[test]
    fn header_back_needs_touch_no_rail_and_a_back_action() {
        assert!(atlas::text_width(Some(b"Back"), BACK_FONT, false) <= BACK_WIDTH - 2 * BACK_PADDING);
        let render = |screen: Screen, caps, title, has_back| {
            let layout = ShellLayout::new(screen, caps);
            let mut frame = [0; crate::FRAME_BYTES];
            let mut canvas = UiCanvas::portrait(Some(&mut frame));
            draw_page_title(&mut canvas, &layout, title, has_back, &mut ());
            frame
        };
        let title = Some(b"Settings" as &[u8]);
        let no_footer = Screen { footer: FooterPolicy::None, ..SCREEN };
        let touch_back = render(no_footer, A4_CAPS, title, true);
        let touch_root = render(no_footer, A4_CAPS, title, false);
        let back_only = render(no_footer, A4_CAPS, None, true);
        let card = ShellLayout::new(no_footer, A4_CAPS).card;
        let left = (card.x + CONTENT_INSET) as usize;
        let top = (card.y + TITLE_TOP_OFFSET) as usize;
        let ink = |frame: &Frame, x: usize, y: usize| {
            frame[(y * WIDTH + x) / 8] & (0x80 >> (x % 8)) != 0
        };
        let back_label_inks = (top + 1..top + 37).any(|y| {
            (left + 1..left + BACK_WIDTH as usize - 1).any(|x| ink(&back_only, x, y))
        });
        assert!(back_label_inks);
        assert!(touch_root.iter().any(|&byte| byte != 0));
        let title_left = left + (BACK_WIDTH + BACK_GAP) as usize;
        assert!((top..top + 38).any(|y| (title_left..WIDTH).any(|x| ink(&touch_back, x, y))));
        let buttons_only = InputCaps { touch: None, ..A4_CAPS };
        assert!(render(no_footer, buttons_only, title, true) == touch_root);
        let invalid_touch = InputCaps { touch: Some(TouchCaps { contacts: 0, wake: false }), ..A4_CAPS };
        assert!(render(no_footer, invalid_touch, title, true) == touch_root);
        let hybrid = InputCaps { touch: A4_CAPS.touch, ..INPUT_CAPS };
        assert!(render(SCREEN, hybrid, title, true) == render(SCREEN, hybrid, title, false));
        assert!(render(no_footer, hybrid, title, true) == touch_back);
        let narrow = Screen { safe: Insets { left: 168, right: 168, ..Insets::ZERO }, ..no_footer };
        assert!(render(narrow, A4_CAPS, title, true) == render(narrow, A4_CAPS, None, true));
        assert_non_identity_monochrome_header_omits_frost_strip_and_keeps_wordmark();
    }

    fn assert_non_identity_monochrome_header_omits_frost_strip_and_keeps_wordmark() {
        let bar = SystemBar::new(Some(c"09:41"), crate::ClockFormat::TwentyFourHour, true, 84);
        let inset = Screen {
            safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },
            footer: FooterPolicy::None,
            ..SCREEN
        };
        let layout = ShellLayout::new(inset, A4_CAPS);
        assert!(!layout.frost_is_identity);
        let mut frame = [0xff; crate::FRAME_BYTES];
        draw_header(&layout, &bar, HomePlane::Monochrome, &mut frame);
        let ink = |frame: &Frame, x: i32, y: i32| {
            frame[(y as usize * WIDTH + x as usize) / 8] & (0x80 >> (x as usize % 8)) != 0
        };
        // No top stipple strip anywhere above the wordmark (y = 0..frost_top + 12).
        for y in 0..layout.frost_top + 12 {
            for x in 0..WIDTH as i32 {
                assert!(!ink(&frame, x, y), "unexpected header ink at ({x}, {y})");
            }
        }
        // Canonical wordmark, centred clock and right-aligned status all draw cleanly.
        assert!((layout.frost_top + 12..layout.frost_top + 40).any(|y| {
            (layout.frost_left + 28..layout.frost_left + 122).any(|x| ink(&frame, x, y))
        }));
        assert!((layout.frost_top + 12..layout.bar_bottom).any(|y| {
            (layout.clock_x - 40..layout.clock_x + 40).any(|x| ink(&frame, x, y))
        }));
        assert!((layout.frost_top + 12..layout.bar_bottom).any(|y| {
            (layout.status_right - 140..layout.status_right).any(|x| ink(&frame, x, y))
        }));

        // Identity layout (X3) preserves the original frosted header byte for byte
        // (base_rows + clock + status blended over the frost raster).
        if SHELL.frost_is_identity {
            let mut x3 = [0; crate::FRAME_BYTES];
            draw_frosted_system_header(&bar, HomePlane::Monochrome, Some(&mut x3));
            let mut reference = [0; crate::FRAME_BYTES];
            base_rows(&SHELL, &mut reference, HomePlane::Monochrome, 0, SHELL.bar_bottom, 0, WIDTH / 8);
            let mut formatted = [0; CLOCK_TEXT_BYTES];
            let clock = format_clock_text(Some(c"09:41"), bar.format, &mut formatted);
            home_text(&mut reference, HomePlane::Monochrome, SHELL.clock_x, SHELL.bar_baseline,
                clock.map(CStr::to_bytes), Face::R24, 112, 1, (0, WIDTH as i32), Some(&SHELL));
            let mut status = [0; 48];
            home_text(&mut reference, HomePlane::Monochrome, SHELL.status_right, SHELL.bar_baseline,
                Some(format_system_status(&mut status, bar.radio_on, bar.battery_known, bar.battery_percent)),
                Face::R21, 180, 2, (0, WIDTH as i32), Some(&SHELL));
            assert_eq!(x3, reference);
            // Confirm frost top edge, wordmark, clock and status are all present.
            assert!((0..10).any(|y| (0..WIDTH as i32).any(|x| ink(&x3, x, y))));
            assert!((12..40).any(|y| (28..122).any(|x| ink(&x3, x, y))));
            assert!((12..SHELL.bar_bottom).any(|y| (SHELL.clock_x - 40..SHELL.clock_x + 40).any(|x| ink(&x3, x, y))));
            assert!((12..SHELL.bar_bottom).any(|y| (SHELL.status_right - 140..SHELL.status_right).any(|x| ink(&x3, x, y))));
        }
    }

}
/// Disjoint borrows forbid aliasing `source` and `frame`. Absent source/dest
/// and unsupported geometries retain the destination. Scratch: one landscape
/// row, frame::HEIGHT bytes.
pub fn frost_sleep_backdrop(
    source: Option<&Frame>,
    frame: Option<&mut Frame>,
    geometry: Geometry,
    plane: HomePlane,
) {
    let (Some(source), Some(frame)) = (source, frame) else {
        return;
    };
    let (w, h) = (i32::from(geometry.width), i32::from(geometry.height));
    if !newt_core::frame::is_frame_size(w as usize, h as usize) {
        return;
    }
    let radius = 12;
    let mut columns = [0u8; newt_core::frame::HEIGHT];
    let ink = |x: i32, y: i32| {
        let at = (y * w + x) as usize;
        (source[at / 8] >> (7 - (at & 7))) & 1
    };
    for yy in 0..=radius {
        for x in 0..w {
            columns[x as usize] += ink(x, yy);
        }
    }
    const BAYER: [u32; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    for y in 0..h {
        if y > 0 {
            for x in 0..w {
                if y > radius {
                    columns[x as usize] -= ink(x, y - radius - 1);
                }
                if y + radius < h {
                    columns[x as usize] += ink(x, y + radius);
                }
            }
        }
        let rows = ((h - 1).min(y + radius) - 0.max(y - radius) + 1) as u32;
        let mut black = 0u32;
        for xx in 0..=radius {
            black += u32::from(columns[xx as usize]);
        }
        for x in 0..w {
            if x > 0 {
                if x > radius {
                    black -= u32::from(columns[(x - radius - 1) as usize]);
                }
                if x + radius < w {
                    black += u32::from(columns[(x + radius) as usize]);
                }
            }
            let area = rows * ((w - 1).min(x + radius) - 0.max(x - radius) + 1) as u32;
            let denominator = 255 * area;
            let light = (denominator - black * 128) * 3;
            let threshold = BAYER[((y & 3) * 4 + (x & 3)) as usize];
            let mut tone = light / denominator;
            if tone < 3 && (light % denominator) * 16 > denominator * threshold {
                tone += 1;
            }
            let set = match plane {
                HomePlane::Monochrome => black * 128 * 16 > denominator * threshold,
                HomePlane::Lsb => tone & 1 != 0,
                HomePlane::Msb => tone & 2 != 0,
            };
            let at = (y * w + x) as usize;
            let mask = 0x80 >> (at & 7);
            if set {
                frame[at / 8] |= mask;
            } else {
                frame[at / 8] &= !mask;
            }
        }
    }
}
