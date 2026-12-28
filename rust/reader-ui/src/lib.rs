//! Reading screen dispatch, overlays, chrome and reader owners. MIT; Inter OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
#[cfg(feature = "hub")]
extern crate newt_hub_mark;
mod chrome;
mod compose;
mod dispatch;
mod external_owner;
#[cfg(feature = "embedded-sample")]
mod sample_owner;
#[cfg(feature = "embedded-sample")]
pub use sample_owner::SampleOperation;
mod restore_policy;
pub use restore_policy::RestorePolicy;
mod restored_loan;
pub use restored_loan::with_restored_frame;
mod physical_source;
mod source_state;
pub use source_state::ReaderSourceState;
pub use physical_source::{PendingReaderSource, PhysicalSource, PhysicalSourceRef, ReaderSource,
    SourceAuthorizer, SourceOperations, StrictOperations, StrictSource};
mod lifecycle;
mod notice;
#[cfg(feature = "hub-demo")]
pub use notice::render_page_notice;
pub use notice::{PageNoticeAction, PageNoticePaint};
mod overlay;
mod owner;
pub use external_owner::*;
mod statistics;
mod working;
pub use chrome::*;
pub use compose::*;
use core::fmt::{self, Write};
pub use dispatch::*;
pub use lifecycle::*;
use newt_core::frame::{FooterPolicy, LayoutRect, SCREEN, Screen};
pub use newt_core::{
    app::Action,
    frame::Frame,
    preferences::{Orientation, TextSize, ViewSettings},
};
use newt_ui_canvas::UiCanvas;
pub use overlay::*;
pub use owner::*;
pub use statistics::*;
pub use working::*;
fn cstr(s: &[u8]) -> &[u8] {
    &s[..s.iter().position(|&v| v == 0).unwrap_or(s.len())]
}
struct Buffer<'a> {
    bytes: &'a mut [u8],
    used: usize,
}
impl<'a> Buffer<'a> {
    fn new(bytes: &'a mut [u8]) -> Self {
        if !bytes.is_empty() {
            bytes[0] = 0;
        }
        Self { bytes, used: 0 }
    }
}
impl Write for Buffer<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.bytes.len().saturating_sub(self.used + 1));
        self.bytes[self.used..self.used + n].copy_from_slice(&s.as_bytes()[..n]);
        self.used += n;
        if self.used < self.bytes.len() {
            self.bytes[self.used] = 0;
        }
        Ok(())
    }
}
fn width(s: &[u8], p: u32, b: bool) -> i32 {
    newt_ui_canvas::text_width(Some(s), p, b)
}
fn text(c: &mut UiCanvas<'_>, x: i32, y: i32, s: &[u8], p: u32, b: bool, w: i32) {
    c.text(x, y, Some(s), p, b, w, true);
}
fn para(c: &mut UiCanvas<'_>, x: i32, y: i32, s: &[u8], p: u32, w: i32, bottom: i32) {
    c.paragraph(x, y, Some(s), p, w, bottom);
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OverlayGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
/// Sync and Reading settings can each use the seventh row, on separate panels.
const SETTINGS_EXTRA_HEIGHT: i32 = SettingsRow::ALL.len().saturating_sub(MENU_ROWS as usize) as i32 * ROW_PITCH;
const OVERLAY_HEIGHT: i32 = 402 + (MENU_ROWS as i32 - 6) * ROW_PITCH;
const OVERLAY_INSET: i32 = 27;
/// Wide enough for the menu's rows; a wider screen keeps the extra space.
const OVERLAY_MAX_WIDTH: i32 = 637;
const OVERLAY_TOP: i32 = 180;
/// Space kept under the tallest panel when the overlay rises on a short screen.
const OVERLAY_BOTTOM_GAP: i32 = 19;
/// Selectable rows start this far under the overlay's top, one per pitch.
const ROW_TOP: i32 = 100;
const ROW_PITCH: i32 = 43;
/// `UiCanvas::focus` draws a row from its top down to its underline.
const ROW_HEIGHT: i32 = 36;
impl OverlayGeometry {
    /// Reading settings needs room for all its rows in either menu layout.
    pub(crate) const fn for_panel(self, panel: ReaderPanel) -> Self {
        let extra = if matches!(panel, ReaderPanel::Settings) { SETTINGS_EXTRA_HEIGHT } else { 0 };
        Self { height: self.height + extra, ..self }
    }
    /// Row `slot` from the top, as drawn.
    pub(crate) const fn row(self, slot: i32) -> OverlayRow {
        OverlayRow { x: self.x + 18, y: self.y + ROW_TOP + slot * ROW_PITCH, width: self.width - 40 }
    }
    /// Touch band for row `slot`: full card width × full row pitch, with the
    /// bottom row extending to the card's bottom edge (drawing is unchanged).
    pub(crate) fn row_band(self, slot: i32, last: bool, screen: Screen) -> LayoutRect {
        let top = self.y + ROW_TOP + slot * ROW_PITCH;
        let card_bottom = self.y + self.height;
        let bottom = if last { card_bottom } else { (top + ROW_PITCH).min(card_bottom) };
        rect_in(screen, self.x, top, self.x + self.width, bottom)
    }
    pub(crate) fn rect_in(self, screen: Screen) -> LayoutRect {
        rect_in(screen, self.x, self.y, self.x + self.width, self.y + self.height)
    }
}
/// One selectable overlay row: where `UiCanvas::focus` draws it.
#[derive(Clone, Copy)]
pub(crate) struct OverlayRow {
    pub x: i32,
    pub y: i32,
    pub width: i32,
}
impl OverlayRow {
    #[cfg(any(test, feature = "hub-demo"))]
    pub(crate) fn rect_in(self, screen: Screen) -> LayoutRect {
        rect_in(screen, self.x, self.y, self.x + self.width, self.y + ROW_HEIGHT)
    }
}
/// Edges clamped to `screen`, so nothing beside an oversized card is lost.
fn rect_in(screen: Screen, left: i32, top: i32, right: i32, bottom: i32) -> LayoutRect {
    let clamp = |value: i32, limit: u16| value.clamp(0, i32::from(limit)) as u16;
    LayoutRect {
        left: clamp(left, screen.width),
        top: clamp(top, screen.height),
        right: clamp(right, screen.width),
        bottom: clamp(bottom, screen.height),
    }
}
/// The logical screen reading pages and their overlays paint, in `settings`'
/// orientation. Pages have no button hints, so they may use the whole safe area.
pub fn reader_screen(settings: ViewSettings) -> Screen {
    settings.orientation.screen(Screen { footer: FooterPolicy::None, ..SCREEN })
}
// Kept out of line: inlined, it grows each caller more than the call costs.
#[inline(never)]
pub fn overlay_geometry(settings: ViewSettings) -> OverlayGeometry {
    overlay_in(reader_screen(settings))
}
/// The overlay sits inset from the safe area's left edge and 180 px down. It
/// rises so the Reading settings panel stays clear of the safe bottom.
fn overlay_in(screen: Screen) -> OverlayGeometry {
    let safe = screen.content_rect();
    let (left, top) = (i32::from(safe.left), i32::from(safe.top));
    let width = i32::from(safe.right) - left;
    let height = i32::from(safe.bottom) - top;
    let tallest = OVERLAY_HEIGHT + SETTINGS_EXTRA_HEIGHT + OVERLAY_BOTTOM_GAP;
    OverlayGeometry {
        x: left + OVERLAY_INSET,
        y: top + OVERLAY_TOP.min(height - tallest).max(0),
        width: OVERLAY_MAX_WIDTH.min(width - 2 * OVERLAY_INSET).max(0),
        height: OVERLAY_HEIGHT,
    }
}

#[cfg(test)]
mod overlay_layout_tests {
    use super::*;
    use newt_core::frame::Insets;

    fn screen(width: u16, height: u16, safe: Insets) -> Screen {
        Screen { width, height, safe, footer: FooterPolicy::None }
    }

    #[test]
    fn x3_overlay_keeps_its_coordinates() {
        let height = if cfg!(feature = "hub-demo") { 445 } else { 402 };
        for (orientation, y, width) in
            [(Orientation::Portrait, 180, 474), (Orientation::LandscapeCcw, 64, 637), (Orientation::LandscapeCw, 64, 637)]
        {
            let settings = ViewSettings { orientation, ..ViewSettings::default() };
            assert_eq!(overlay_geometry(settings), OverlayGeometry { x: 27, y, width, height }, "{orientation:?}");
        }
    }

    #[test]
    fn a4_overlay_centres_and_fits_the_safe_area() {
        let bezel = Insets { top: 24, right: 24, bottom: 8, left: 24 };
        let a4 = screen(552, 768, Insets::ZERO);
        let height = if cfg!(feature = "hub-demo") { 445 } else { 402 };
        assert_eq!(overlay_in(a4), OverlayGeometry { x: 27, y: 180, width: 498, height });
        assert_eq!(
            overlay_in(Orientation::LandscapeCw.screen(a4)),
            OverlayGeometry { x: 27, y: 88, width: 637, height }
        );
        for portrait in [a4, screen(552, 768, bezel)] {
            for orientation in Orientation::ALL {
                let oriented = orientation.screen(portrait);
                let safe = oriented.content_rect();
                let g = overlay_in(oriented);
                assert!(g.x >= i32::from(safe.left) && g.x + g.width <= i32::from(safe.right), "{orientation:?}");
                assert!(g.y >= i32::from(safe.top), "{orientation:?}");
                let settings = g.for_panel(ReaderPanel::Settings);
                assert_eq!(settings.height, 445);
                assert!(settings.y + settings.height + 19 <= i32::from(safe.bottom), "{orientation:?}");
                if orientation == Orientation::Portrait {
                    assert_eq!(2 * g.x + g.width, i32::from(safe.left + safe.right), "portrait centres");
                }
            }
        }
    }

    #[test]
    fn small_screens_never_give_a_negative_overlay() {
        for (width, height, y, overlay_width) in [(1, 1, 0, 0), (40, 900, 180, 0), (900, 40, 0, 637)] {
            let g = overlay_in(screen(width, height, Insets::ZERO));
            assert_eq!((g.x, g.y, g.width), (27, y, overlay_width), "{width}x{height}");
        }
    }
}

mod retained_paint;
