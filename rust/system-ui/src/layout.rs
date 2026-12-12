//! Where the system shell draws, derived from screen and input capabilities.
use crate::{ButtonSlot, Card, data};
use newt_core::frame::{
    ButtonSet, FooterPolicy, HEIGHT, INPUT_CAPS, InputCaps, LayoutRect, SCREEN,
    Screen, WIDTH,
};

/// The header band at the top of the safe area.
const BAR_HEIGHT: i32 = 64;
/// Clock and status baseline within the header band.
const BAR_BASELINE: i32 = 31;
/// The card's inset from the safe sides; the status text ends on its edge.
const CARD_SIDE_INSET: i32 = 28;
/// Gap between the card and the footer (or the safe bottom without one).
const CARD_FOOTER_GAP: i32 = 30;
const PILL_HALF_WIDTH: i32 = 49;

/// One footer pill: its label centre and the byte columns its cell repaints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pill {
    pub centre: i32,
    pub bytes: (usize, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rail {
    pills: [Pill; 4],
    buttons: ButtonSet,
}

impl Rail {
    const fn new(centres: [i16; 4], content: LayoutRect, buttons: ButtonSet) -> Self {
        // Cells clip to whole bytes inside the safe area.
        let end_byte = content.right as usize / 8;
        let first_byte = min((content.left as usize).div_ceil(8), end_byte);
        let mut pills = [Pill { centre: 0, bytes: (0, 0) }; 4];
        let mut slot = 0;
        while slot < pills.len() {
            let x = centres[slot] as i32;
            let start = clamp_byte((x - PILL_HALF_WIDTH).div_euclid(8), first_byte, end_byte);
            let end = clamp_byte((x + PILL_HALF_WIDTH).div_euclid(8) + 1, first_byte, end_byte);
            pills[slot] = Pill { centre: x, bytes: (start, end) };
            slot += 1;
        }
        Self { pills, buttons }
    }

    pub(crate) const fn pill(self, slot: ButtonSlot) -> Option<Pill> {
        if slot.has_button(self.buttons) { Some(self.pills[slot as usize]) } else { None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ShellLayout {
    /// Horizontal centre of the clock.
    pub clock_x: i32,
    /// Right edge of the status text.
    pub status_right: i32,
    /// Clock and status baseline.
    pub bar_baseline: i32,
    /// Exclusive bottom of the header band.
    pub bar_bottom: i32,
    pub card: Card,
    /// Footer rows `footer_top..footer_bottom`; empty without a footer.
    pub footer_top: i32,
    pub footer_bottom: i32,
    pub rail: Option<Rail>,
    /// No rail labels the buttons and touch reaches the card, so the card
    /// itself shows the footer's actions: Back in the header, a page's own
    /// Confirm as a row.
    pub touch_actions: bool,
    /// Screen position of the frost raster's top-left pixel. The raster is
    /// centred, so it crops or pads equally on both sides, and starts at the
    /// safe top so its wordmark stays in the header band.
    pub frost_left: i32,
    pub frost_top: i32,
    /// The only pixels frost may paint: the safe area, through the footer.
    pub frost_clip: LayoutRect,
    /// Every frost pixel lands where it sits in the source, so rows can be
    /// copied byte for byte.
    pub frost_is_identity: bool,
}

impl ShellLayout {
    pub(crate) const fn new(mut screen: Screen, caps: InputCaps) -> Self {
        let centres = caps.rail_centres(screen);
        if centres.is_none() {
            screen.footer = FooterPolicy::None;
        }
        let content = screen.content_rect();
        let (left, right) = (content.left as i32, content.right as i32);
        let centre = screen.centre_x() as i32;
        let bar_bottom = content.top as i32 + BAR_HEIGHT;
        let footer_top = screen.footer_top() as i32;
        // A screen too short for its footer collapses it rather than overrun.
        let safe_bottom = screen.height as i32 - screen.safe.bottom as i32;
        let footer_bottom = footer_top + screen.footer.height() as i32;
        let footer_bottom = if footer_bottom > safe_bottom { footer_top } else { footer_bottom };
        let card_x = left + CARD_SIDE_INSET;
        let card = Card {
            x: card_x,
            y: bar_bottom,
            width: max0(right - CARD_SIDE_INSET - card_x),
            height: max0(footer_top - CARD_FOOTER_GAP - bar_bottom),
        };
        let frost_left = centre - (data::BASE_WIDTH / 2) as i32;
        let frost_top = content.top as i32;
        let frost_clip = LayoutRect { bottom: footer_bottom as u16, ..content };
        let rail = match centres {
            Some(centres) => Some(Rail::new(centres, content, caps.buttons)),
            None => None,
        };
        Self {
            clock_x: centre,
            status_right: card.x + card.width,
            bar_baseline: content.top as i32 + BAR_BASELINE,
            bar_bottom,
            card,
            footer_top,
            footer_bottom,
            rail,
            touch_actions: rail.is_none() && caps.has_touch(),
            frost_left,
            frost_top,
            frost_clip,
            // A source-sized clip covering the whole screen puts the frost
            // origin at 0,0, so only the footer anchor remains to check.
            frost_is_identity: screen.width as usize == data::BASE_WIDTH
                && screen.height as usize == data::BASE_HEIGHT
                && frost_clip.left == 0
                && frost_clip.top == 0
                && frost_clip.right == screen.width
                && frost_clip.bottom == screen.height
                && footer_top == data::BASE_FOOTER_TOP,
        }
    }

    /// Source pixel for screen `(x, y)`, or `None` where the raster has none.
    /// Body rows follow the frost origin; the source footer is one cutout
    /// drawn only in this screen's footer rows, so a shorter or taller body
    /// keeps the source rows and a screen without a footer shows none of it.
    pub(crate) const fn frost_source(self, x: i32, y: i32) -> Option<(usize, usize)> {
        let clip = self.frost_clip;
        if x < clip.left as i32 || x >= clip.right as i32 || y < clip.top as i32 || y >= clip.bottom as i32 {
            return None;
        }
        let x = x - self.frost_left;
        let y = if y >= self.footer_top {
            data::BASE_FOOTER_TOP + y - self.footer_top
        } else if y - self.frost_top < data::BASE_FOOTER_TOP {
            y - self.frost_top
        } else {
            return None;
        };
        if x < 0 || y < 0 || x >= data::BASE_WIDTH as i32 || y >= data::BASE_HEIGHT as i32 {
            return None;
        }
        Some((x as usize, y as usize))
    }
}

/// Text keeps this far from the glass, and at least `PAGE_SAFE_MARGIN` inside
/// the safe area, so a bezel inset and a bare edge both get a calm gutter.
const PAGE_GLASS_MARGIN: i32 = 26;
const PAGE_SAFE_MARGIN: i32 = 12;
/// The title band under the header; it grows to hold a full-height Back.
const TITLE_BAND: i32 = 62;
const TITLE_BASELINE: i32 = 37;
const TITLE_PIXELS: i32 = 32;
/// Body text stops this far above the footer, or the safe bottom without one.
const PAGE_BOTTOM_GAP: i32 = 24;
/// The typographic Back target where touch replaces the rail's Back.
const BACK_TARGET_WIDTH: i32 = 104;
const BACK_TARGET_HEIGHT: i32 = 64;
/// Space between Back and a centred title.
const BACK_TITLE_GAP: i32 = 8;

/// A primary page: the whole frame under the header is its own paper, with
/// no card. Text sits in one column; rows and Back take the full safe width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageLayout {
    /// Every page pixel and target: the safe width, header to footer.
    pub clip: Card,
    pub left: i32,
    pub width: i32,
    pub title_top: i32,
    /// The title's box: past Back's gap to the column's right edge.
    pub title_left: i32,
    pub title_width: i32,
    /// Beside Back the title centres here, moving right only to clear Back.
    pub title_centre: Option<i32>,
    pub body_top: i32,
    pub bottom: i32,
    /// Back in the title band, only where no rail labels a Back button.
    pub back: Option<Card>,
}

impl PageLayout {
    pub(crate) const fn new(shell: ShellLayout, screen: Screen) -> Self {
        let content = screen.content_rect();
        let (safe_left, safe_right) = (content.left as i32, content.right as i32);
        let left = max(PAGE_GLASS_MARGIN, safe_left + PAGE_SAFE_MARGIN);
        let right = min_i32(screen.width as i32 - PAGE_GLASS_MARGIN, safe_right - PAGE_SAFE_MARGIN);
        let width = max0(right - left);
        let band = if shell.touch_actions { BACK_TARGET_HEIGHT } else { TITLE_BAND };
        let back = if shell.touch_actions {
            Some(Card { x: safe_left, y: shell.bar_bottom, width: BACK_TARGET_WIDTH, height: BACK_TARGET_HEIGHT })
        } else {
            None
        };
        let (title_left, title_width, title_centre) = match back {
            Some(back) => {
                let title_left = back.x + back.width + BACK_TITLE_GAP;
                (title_left, max0(right - title_left), Some(shell.clock_x))
            }
            None => (left, width, None),
        };
        Self {
            clip: Card {
                x: safe_left,
                y: shell.bar_bottom,
                width: max0(safe_right - safe_left),
                height: max0(shell.footer_top - shell.bar_bottom),
            },
            left,
            width,
            title_top: shell.bar_bottom + TITLE_BASELINE - TITLE_PIXELS,
            title_left,
            title_width,
            title_centre,
            body_top: shell.bar_bottom + band,
            bottom: max(shell.bar_bottom + band, shell.footer_top - PAGE_BOTTOM_GAP),
            back,
        }
    }
}

const fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

const fn min_i32(a: i32, b: i32) -> i32 {
    if a < b { a } else { b }
}

const fn min(a: usize, b: usize) -> usize {
    if a < b { a } else { b }
}

const fn max0(value: i32) -> i32 {
    if value < 0 { 0 } else { value }
}

const fn clamp_byte(byte: i32, low: usize, high: usize) -> usize {
    if byte < low as i32 {
        low
    } else if byte > high as i32 {
        high
    } else {
        byte as usize
    }
}

/// This device's shell. Drawing indexes the frame by `WIDTH`/`HEIGHT`.
pub(crate) const SHELL: ShellLayout = ShellLayout::new(SCREEN, INPUT_CAPS);
pub(crate) const PAGE: PageLayout = PageLayout::new(SHELL, SCREEN);
const _: () = assert!(SCREEN.width as usize == WIDTH && SCREEN.height as usize == HEIGHT);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_device::{A4, A4_CAPS};
    use newt_core::frame::{HintPlacement, Insets};

    const WIDE_RAIL: InputCaps = InputCaps {
        hints: HintPlacement::Rail { centres: [107, 213, 343, 449] },
        ..INPUT_CAPS
    };

    const fn wide(safe: Insets, footer: FooterPolicy, caps: InputCaps) -> ShellLayout {
        ShellLayout::new(Screen { safe, footer, ..A4 }, caps)
    }
    fn centres(layout: ShellLayout) -> [i32; 4] {
        layout.rail.unwrap().pills.map(|pill| pill.centre)
    }

    #[test]
    fn x3_keeps_the_reviewed_pixels() {
        assert_eq!((SCREEN.width, SCREEN.height), (528, 792));
        assert_eq!((SHELL.clock_x, SHELL.status_right, SHELL.bar_baseline, SHELL.bar_bottom), (264, 500, 31, 64));
        assert_eq!(SHELL.card, Card { x: 28, y: 64, width: 472, height: 654 });
        assert_eq!((SHELL.footer_top, SHELL.footer_bottom), (748, 792));
        assert_eq!(centres(SHELL), [95, 201, 331, 437]);
        assert_eq!(SHELL.rail.unwrap().pills.map(|pill| pill.bytes), [(5, 19), (19, 32), (35, 48), (48, 61)]);
        assert_eq!((SHELL.frost_left, SHELL.frost_top), (0, 0));
        assert!(SHELL.frost_is_identity);
    }

    #[test]
    fn wide_button_screen_uses_its_own_centres() {
        let shell = wide(Insets::ZERO, FooterPolicy::ButtonHints, WIDE_RAIL);
        assert_eq!((shell.clock_x, shell.status_right), (276, 524));
        assert_eq!(shell.card, Card { x: 28, y: 64, width: 496, height: 630 });
        assert_eq!((shell.footer_top, shell.footer_bottom), (724, 768));
        assert_eq!(centres(shell), [107, 213, 343, 449]);
        // The raster is centred: 12 px of white each side, footer bottom-anchored.
        assert_eq!(shell.frost_left, 12);
        assert!(!shell.frost_is_identity);
        assert_eq!(shell.frost_source(11, 0), None);
        assert_eq!(shell.frost_source(12, 0), Some((0, 0)));
        assert_eq!(shell.frost_source(539, 723), Some((527, 723)));
        assert_eq!(shell.frost_source(540, 0), None);
        assert_eq!(shell.frost_source(12, 724), Some((0, 748)));
        assert_eq!(shell.frost_source(12, 767), Some((0, 791)));
    }

    #[test]
    fn no_footer_reclaims_its_rows_for_the_card() {
        let hints = wide(Insets::ZERO, FooterPolicy::ButtonHints, WIDE_RAIL);
        let none = wide(Insets::ZERO, FooterPolicy::None, A4_CAPS);
        assert_eq!(none, wide(Insets::ZERO, FooterPolicy::ButtonHints, A4_CAPS));
        let no_footer = wide(Insets::ZERO, FooterPolicy::None, WIDE_RAIL);
        assert_eq!((no_footer.footer_top, no_footer.footer_bottom), (768, 768));
        assert_eq!(no_footer.rail, None);
        assert_eq!((none.clock_x, none.status_right), (276, 524));
        assert_eq!(none.rail, None);
        assert_eq!((none.footer_top, none.footer_bottom), (768, 768));
        assert_eq!(none.card.height, hints.card.height + 44);
        assert_eq!(none.card.y + none.card.height, 768 - 30);
        // Without a footer, no row shows the source's button-hint cutout.
        for y in 0..768 {
            assert!(!matches!(none.frost_source(12, y), Some((_, sy)) if sy >= 748));
        }
    }

    #[test]
    fn safe_insets_move_header_card_footer_and_frost() {
        // The A4 fixture's insets (rust/core/tests/screen_geometry.rs).
        let safe = Insets { top: 24, right: 24, bottom: 8, left: 24 };
        let shell = wide(safe, FooterPolicy::ButtonHints, WIDE_RAIL);
        assert_eq!((shell.clock_x, shell.status_right), (276, 500));
        assert_eq!((shell.bar_baseline, shell.bar_bottom), (55, 88));
        assert_eq!(shell.card, Card { x: 52, y: 88, width: 448, height: 598 });
        assert_eq!((shell.footer_top, shell.footer_bottom), (716, 760));
        assert_eq!(centres(shell), [107, 213, 343, 449]);
        // The raster stays centred and starts at the safe top, so its wordmark
        // stays in the header band; insets clip it on every side.
        assert_eq!((shell.frost_left, shell.frost_top), (12, 24));
        assert_eq!(shell.frost_source(24, 23), None);
        assert_eq!(shell.frost_source(23, 24), None);
        assert_eq!(shell.frost_source(24, 24), Some((12, 0)));
        assert_eq!(shell.frost_source(527, 24), Some((515, 0)));
        assert_eq!(shell.frost_source(528, 24), None);
        assert_eq!(shell.frost_source(24, 716), Some((12, 748)));
        assert_eq!(shell.frost_source(24, 760), None);
        // Without a footer the card gains 44 px and the bottom inset stays white.
        let none = wide(safe, FooterPolicy::None, A4_CAPS);
        assert_eq!(none.card.height, shell.card.height + 44);
        assert_eq!((none.footer_top, none.footer_bottom), (760, 760));
        assert_eq!(none.frost_source(24, 759), Some((12, 735)));
        assert_eq!(none.frost_source(24, 760), None);
    }

    #[test]
    fn primary_pages_use_the_safe_width_under_the_header() {
        // X3: no insets; Back stays on the rail, so the title starts the column.
        if !SHELL.touch_actions {
            assert_eq!((PAGE.left, PAGE.width, PAGE.body_top, PAGE.bottom), (26, 476, 126, 724));
            assert_eq!(PAGE.clip, Card { x: 0, y: 64, width: 528, height: 684 });
            assert_eq!((PAGE.title_left, PAGE.title_width, PAGE.title_top, PAGE.title_centre), (26, 476, 69, None));
            assert_eq!(PAGE.back, None);
        }
        // A4: insets and touch; Back takes the band's left, the title centres clear of it.
        let screen = Screen { safe: Insets { top: 24, right: 24, bottom: 8, left: 24 }, ..A4 };
        let page = PageLayout::new(ShellLayout::new(screen, A4_CAPS), screen);
        assert_eq!((page.left, page.width, page.body_top, page.bottom), (36, 480, 152, 736));
        assert_eq!(page.clip, Card { x: 24, y: 88, width: 504, height: 672 });
        assert_eq!(page.back, Some(Card { x: 24, y: 88, width: 104, height: 64 }));
        assert_eq!((page.title_left, page.title_width, page.title_top, page.title_centre), (136, 380, 93, Some(276)));
    }

    #[test]
    fn any_screen_stays_in_bounds() {
        let insets = [
            Insets::ZERO,
            Insets { top: 24, right: 24, bottom: 8, left: 24 },
            Insets { top: 1, right: 1, bottom: 1, left: 1 },
            Insets { top: 0, right: 274, bottom: 0, left: 274 },
            Insets { top: 300, right: 0, bottom: 300, left: 0 },
        ];
        for (width, height) in [(480, 640), (200, 300), (40, 40), (4, 100), (1, 1), (800, 1200)] {
            for safe in insets {
                for footer in [FooterPolicy::ButtonHints, FooterPolicy::None] {
                    let screen = Screen { width, height, safe, footer };
                    let shell = ShellLayout::new(screen, INPUT_CAPS);
                    let content = screen.content_rect();
                    assert!(shell.card.width >= 0 && shell.card.height >= 0);
                    let page = PageLayout::new(shell, screen);
                    assert!(page.width >= 0 && page.title_width >= 0 && page.body_top <= page.bottom);
                    assert!(page.clip.x >= 0 && page.clip.x + page.clip.width <= i32::from(width));
                    assert!(shell.footer_top <= shell.footer_bottom && shell.footer_bottom <= i32::from(height));
                    for pill in shell.rail.into_iter().flat_map(|rail| rail.pills) {
                        let (start, end) = pill.bytes;
                        assert!(start <= end && end <= usize::from(width) / 8);
                    }
                    for y in -1..=i32::from(height) {
                        for x in -1..=i32::from(width) {
                            let Some((sx, sy)) = shell.frost_source(x, y) else { continue };
                            assert!(sx < data::BASE_WIDTH && sy < data::BASE_HEIGHT);
                            // Frost stays in the safe area, and only footer rows show the source footer.
                            assert!((i32::from(content.left)..i32::from(content.right)).contains(&x));
                            assert!(i32::from(content.top) <= y && y < shell.footer_bottom);
                            assert!(sy < 748 || (shell.footer_top..shell.footer_bottom).contains(&y));
                        }
                    }
                }
            }
        }
    }
}
