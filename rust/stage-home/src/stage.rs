use crate::{
    canvas::{Anchor::*, Paper::*, StageCanvas},
    layout::{
        BOOK_TOP, LAYOUT, PILL_HEIGHT, PILL_TOP, READ_HINT_HEIGHT, StageLayout, StageRail, READ_HINT_TOP, SECTION_COUNT,
        TITLE_LINE_HEIGHT, TITLE_LINES, TITLE_Y,
    },
    span::{Span, wrap},
    *,
};
use newt_core::app::{HomeSection, home_section, home_section_title};
use newt_core::frame::INPUT_CAPS;
use newt_core::hit_target::HitTargets;
use crate::words::{BookPrompt, book_prompt};
use newt_ui_canvas::atlas::Face::{self, *};
fn text(
    c: &mut StageCanvas<'_>,
    x: i32,
    y: i32,
    t: &[u8],
    face: Face,
    w: i32,
    a: crate::canvas::Anchor,
) {
    c.text(x, y, Span::plain(t), face, w, a, 0, Backdrop);
}
fn white_text(
    c: &mut StageCanvas<'_>,
    x: i32,
    y: i32,
    t: &[u8],
    face: Face,
    w: i32,
    a: crate::canvas::Anchor,
    ink: u32,
) {
    c.text(x, y, Span::plain(t), face, w, a, ink, White);
}
fn ceil(t: &[u8], f: Face) -> i32 {
    (Span::plain(t).width(f) + 63) / 64
}
fn header(c: &mut StageCanvas<'_>, info: &HeaderInfo, d: &HomeData<'_>) {
    let mut clock = [0; newt_core::clock_format::CLOCK_TEXT_BYTES];
    text(c, LAYOUT.centre, LAYOUT.top + 31, d.clock_text(&mut clock), R24, 112, Middle);
    let mut value = [0; 32];
    let mut w = crate::words::LineWriter::new(&mut value, 0);
    w.put("Offline · ".as_bytes());
    if info.battery_known && info.battery_percent <= 100 {
        w.number(u32::from(info.battery_percent));
    } else {
        w.put(b"--");
    }
    w.put(b"%");
    text(c, i32::from(LAYOUT.body.right) - 28, LAYOUT.top + 31, &value, R21, 180, End);
}
fn mat(c: &mut StageCanvas<'_>, x: i32, y: i32, w: i32, h: i32) {
    c.rrect(x - 6, y - 6, w + 12, h + 12, 0, 3);
    c.frame(x - 6, y - 6, w + 12, h + 12, 0, 1, 1);
}
fn empty_slot(c: &mut StageCanvas<'_>, label: Option<&[u8]>) {
    c.rrect(LAYOUT.centre - 90, LAYOUT.top + BOOK_TOP, 180, 264, 0, 3);
    c.frame(LAYOUT.centre - 84, LAYOUT.top + 62, 168, 252, 0, 1, 1);
    if let Some(label) = label {
        white_text(c, LAYOUT.centre, LAYOUT.top + 196, label, R21, 168, Middle, 1);
    }
}
fn cover(c: &mut StageCanvas<'_>, cover: &PreparedHomeCover<'_>) {
    let (left, top) = LAYOUT.cover_origin();
    mat(c, left, top, 144, 188);
    for y in 0..188 {
        for x in 0..144 {
            let bits = cover.pixels[y * 18 + x / 8];
            c.pixel(
                left + x as i32,
                top + y as i32,
                if bits & (0x80 >> (x % 8)) != 0 { 0 } else { 3 },
            );
        }
    }
}
fn missing_cover(c: &mut StageCanvas<'_>, title: &[u8]) {
    let left = LAYOUT.centre - 72;
    mat(c, LAYOUT.centre - 84, LAYOUT.top + 62, 168, 252);
    c.frame(LAYOUT.centre - 84, LAYOUT.top + 62, 168, 252, 0, 1, 0);
    let (lines, n) = wrap::<4>(title, B24, 144);
    for (i, line) in lines[..n].iter().enumerate() {
        c.text(left, LAYOUT.top + 96 + i as i32 * 26, *line, B24, 144, Start, 0, White);
    }
    white_text(c, left, LAYOUT.top + 300, b"No cover", R21, 144, Start, 1);
}
fn book(c: &mut StageCanvas<'_>, d: &HomeData<'_>, w: &HomeText, no_card: bool, focus: HomeFocusStyle) {
    let centre = LAYOUT.centre;
    let title_width = LAYOUT.title_width;
    let (lines, n) = wrap::<TITLE_LINES>(&w.title, B32, title_width);
    let mut y = LAYOUT.top + TITLE_Y;
    for line in &lines[..n] {
        c.text(centre, y, *line, B32, title_width, Middle, 0, Backdrop);
        y += TITLE_LINE_HEIGHT;
    }
    text(c, centre, y + 4, &w.progress, R24, title_width, Middle);
    let percent = d.shown_percent();
    if !no_card && d.reading_available && !d.progress_unavailable && (0..=100).contains(&percent) {
        let width = 220.min(title_width);
        let left = centre - width / 2;
        c.frame(left, y + 18, width, 6, 2, 1, 0);
        c.rrect(left, y + 18, (width * percent + 50) / 100, 6, 2, 0);
    }
    if d.flags & (CARD_FLAGS | SAVE_WARNING) != 0 {
        text(c, centre, y + 68, w.hint, R24, title_width, Middle);
        return;
    }
    let tail = match book_prompt(&INPUT_CAPS, focus == HomeFocusStyle::None, d.ready_to_begin()) {
        BookPrompt::AfterReadKey(tail) => tail,
        BookPrompt::Line(line) => {
            if INPUT_CAPS.touch_first() && focus == HomeFocusStyle::None {
                let width = ceil(line, R24) + 48;
                c.frame(centre - width / 2, y + PILL_TOP, width, PILL_HEIGHT, PILL_HEIGHT / 2, 2, 0);
            }
            text(c, centre, y + 68, line, R24, title_width, Middle);
            return;
        }
    };
    let key = ceil(b"Read", R21) + 20;
    let left = centre - (key + 10 + ceil(tail, R24)) / 2;
    c.frame(left, y + READ_HINT_TOP, key, READ_HINT_HEIGHT, 6, 2, 0);
    text(c, left + key / 2, y + 68, b"Read", R21, i32::from(LAYOUT.screen.width) * 2, Middle);
    text(c, left + key + 10, y + 68, tail, R24, i32::from(LAYOUT.screen.width) * 2, Start);
}
#[inline(never)]
fn stage_book(
    c: &mut StageCanvas<'_>,
    d: &HomeData<'_>,
    prepared: Option<&PreparedHomeCover<'_>>,
    no_card: bool,
    focus: HomeFocusStyle,
) {
    let w = crate::words::stage_text_with_input(d, focus == HomeFocusStyle::None);
    if no_card {
        empty_slot(c, None);
    } else if let Some(p) = prepared.filter(|p| p.ready && d.flags & CARD_FLAGS == 0) {
        cover(c, p);
    } else {
        missing_cover(c, &w.title);
    }
    book(c, d, &w, no_card, focus);
}
fn icon(c: &mut StageCanvas<'_>, section: HomeSection, cx: i32, cy: i32) {
    match section {
        HomeSection::Books => {
            for side in [-1, 1] {
                c.triangle(
                    cx + side * 24,
                    cy - 14,
                    cx + side * 3,
                    cy - 10,
                    cx + side * 3,
                    cy + 16,
                    0,
                );
                c.triangle(
                    cx + side * 24,
                    cy - 14,
                    cx + side * 3,
                    cy + 16,
                    cx + side * 24,
                    cy + 12,
                    0,
                );
            }
        }
        // Three solid rising bars filling a 38 px square.
        HomeSection::Stats => {
            for (dx, h) in [(-19, 18), (-5, 28), (9, 38)] {
                c.rrect(cx + dx, cy + 19 - h, 10, h, 3, 0);
            }
        }
        HomeSection::Settings => {
            c.frame(cx - 15, cy - 21, 30, 42, 4, 3, 0);
            c.frame(cx - 9, cy - 14, 18, 20, 0, 2, 0);
            c.rrect(cx - 6, cy + 11, 12, 3, 0, 0);
        }
    }
}
fn dock(c: &mut StageCanvas<'_>, focused: HomeSection, focus: HomeFocusStyle) {
    let quiet = focus == HomeFocusStyle::BinaryCursor;
    for i in 0..SECTION_COUNT {
        let tile = LAYOUT.tile(i);
        let (x, top) = (i32::from(tile.left), i32::from(tile.top));
        let (w, h) = (i32::from(tile.right) - x, i32::from(tile.bottom) - top);
        let centre = x + w / 2;
        let section = home_section(i as u32);
        let on = section == focused && focus != HomeFocusStyle::None;
        if on && !quiet {
            c.halo(x, top, w, h);
        }
        c.rrect(x, top, w, h, 10, 3);
        c.frame(x, top, w, h, 10, if on && !quiet { 4 } else { 2 }, 0);
        if quiet && on {
            let mark = LAYOUT.focus(i);
            c.rrect(
                i32::from(mark.left), i32::from(mark.top),
                i32::from(mark.right - mark.left), i32::from(mark.bottom - mark.top),
                0, 0,
            );
        }
        icon(c, section, centre, top + 54);
        white_text(
            c,
            centre,
            top + 110,
            home_section_title(section).as_bytes(),
            if on && !quiet { B24 } else { R24 },
            116,
            Middle,
            0,
        );
    }
}
fn rail(c: &mut StageCanvas<'_>, read: bool) {
    let Some(StageRail { top, centres }) = LAYOUT.rail else {
        return;
    };
    for (i, cx) in centres.into_iter().enumerate() {
        let cx = i32::from(cx);
        if i == 0 && !read {
            continue;
        }
        c.rrect(cx - 47, top, 94, 42, 7, 3);
        c.frame(cx - 47, top, 94, 42, 7, 2, 0);
        if i == 2 {
            c.triangle(cx + 8, top + 11, cx + 8, top + 31, cx - 9, top + 21, 0);
        } else if i == 3 {
            c.triangle(cx - 8, top + 11, cx - 8, top + 31, cx + 9, top + 21, 0);
        } else {
            let label: &[u8] = if i == 0 { b"Read" } else { b"Select" };
            let face = if ceil(label, R28) <= 86 {
                R28
            } else if ceil(label, R24) <= 86 {
                R24
            } else {
                R21
            };
            white_text(c, cx, top + 30, label, face, 90, Middle, 0);
        }
    }
}
/// Home's touch targets in `targets.screen()`, from the geometry Home draws
/// with. The book reads on a tap only when Home shows one: not without the
/// card, nor with no book.
pub fn stage_home_hit_targets<const N: usize>(data: &HomeData<'_>, targets: &mut HitTargets<N>) {
    let layout = StageLayout::new(targets.screen(), INPUT_CAPS);
    layout.hit_targets(data.flags & NO_CARD == 0 && data.book_title.is_some(), targets);
}
/// None mirrors the null frame no-op. Full-sized mutable borrow excludes short/aliased frames.
pub fn render_stage_home_focus(selected: u32, plane: HomePlane, frame: Option<&mut Frame>) -> bool {
    let Some(frame) = frame.filter(|_| (selected as usize) < SECTION_COUNT) else {
        return false;
    };
    for i in 0..SECTION_COUNT {
        let set = if plane == HomePlane::Monochrome {
            i as u32 == selected
        } else {
            i as u32 != selected
        };
        let mark = LAYOUT.focus(i);
        for y in mark.top..mark.bottom {
            for x in mark.left..mark.right {
                let at = usize::from(y) * usize::from(LAYOUT.screen.width) + usize::from(x);
                let mask = 0x80 >> (at % 8);
                if set {
                    frame[at / 8] |= mask;
                } else {
                    frame[at / 8] &= !mask;
                }
            }
        }
    }
    true
}
pub fn render_stage_home_focused(
    state: &AppState,
    info: &HeaderInfo,
    data: &HomeData<'_>,
    plane: HomePlane,
    frame: Option<&mut Frame>,
    backdrop: &StageBackdrop,
    cover: Option<&PreparedHomeCover<'_>>,
    focus: HomeFocusStyle,
) {
    let Some(frame) = frame else {
        return;
    };
    draw(StageCanvas::new(plane, frame, backdrop), state, info, data, cover, focus);
}
/// Paints Home's Msb plane into portrait `msb` and its Lsb plane into
/// `native_lsb` in native panel order, in one pass. The planes match
/// `render_home` for each plane, with the Lsb plane through
/// `to_native_selectors`.
pub fn render_home_direct(
    state: &AppState,
    info: &HeaderInfo,
    data: &HomeData<'_>,
    msb: &mut Frame,
    native_lsb: &mut Frame,
    style: &HomeStyle<'_>,
    cover: Option<&PreparedHomeCover<'_>>,
) {
    let backdrop = style.backdrop.unwrap_or(APPROVED_BACKDROP);
    draw(StageCanvas::paired(msb, native_lsb, backdrop), state, info, data, cover, style.focus);
}
fn draw(
    mut c: StageCanvas<'_>,
    state: &AppState,
    info: &HeaderInfo,
    data: &HomeData<'_>,
    cover: Option<&PreparedHomeCover<'_>>,
    focus: HomeFocusStyle,
) {
    header(&mut c, info, data);
    let no_card = data.flags & NO_CARD != 0;
    let no_book = !no_card && data.book_title.is_none();
    if no_book {
        empty_slot(&mut c, Some(b"No book"));
        text(
            &mut c, LAYOUT.centre, LAYOUT.top + 380, b"Nothing to resume", B32,
            LAYOUT.title_width, Middle,
        );
        text(
            &mut c,
            LAYOUT.centre,
            LAYOUT.top + 420,
            b"Choose a book in Books.",
            R24,
            LAYOUT.title_width,
            Middle,
        );
    } else {
        stage_book(&mut c, data, cover, no_card, focus);
    }
    dock(&mut c, home_section(state.selected), focus);
    rail(&mut c, !no_book);
}
pub fn render_stage_home(
    state: &AppState,
    info: &HeaderInfo,
    data: &HomeData<'_>,
    plane: HomePlane,
    frame: Option<&mut Frame>,
    backdrop: &StageBackdrop,
    cover: Option<&PreparedHomeCover<'_>>,
) {
    render_stage_home_focused(
        state,
        info,
        data,
        plane,
        frame,
        backdrop,
        cover,
        HomeFocusStyle::Approved,
    );
}
pub fn render_home(
    state: &AppState,
    info: &HeaderInfo,
    data: &HomeData<'_>,
    plane: HomePlane,
    frame: Option<&mut Frame>,
    style: &HomeStyle<'_>,
    cover: Option<&PreparedHomeCover<'_>>,
) {
    render_stage_home_focused(
        state,
        info,
        data,
        plane,
        frame,
        style.backdrop.unwrap_or(APPROVED_BACKDROP),
        cover,
        style.focus,
    );
}
