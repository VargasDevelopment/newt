// SPDX-License-Identifier: MIT
use newt_core::frame::{FooterPolicy, Insets, LayoutRect, SCREEN, Screen};
use newt_core::preferences::Orientation;

const A4: Screen = Screen {
    width: 552,
    height: 768,
    safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },
    footer: FooterPolicy::None,
};

#[test]
fn x3_matches_existing_portrait_geometry() {
    const LAYOUT: (LayoutRect, u16, u16, u16) =
        (SCREEN.content_rect(), SCREEN.centre_x(), SCREEN.footer_top(), SCREEN.body_bottom());

    assert!(SCREEN.is_valid());
    assert_eq!(SCREEN.safe, Insets::ZERO);
    assert_eq!(SCREEN.footer, FooterPolicy::ButtonHints);
    assert_eq!((SCREEN.width, SCREEN.height), (528, 792));
    assert_eq!(LAYOUT, (LayoutRect { left: 0, top: 0, right: 528, bottom: 748 }, 264, 748, 748));
}

#[test]
fn a_screen_without_button_hints_reclaims_the_footer_inside_the_safe_area() {
    let with_hints = Screen { footer: FooterPolicy::ButtonHints, ..A4 };
    for (screen, bottom) in [(A4, 760), (with_hints, 716)] {
        assert!(screen.is_valid());
        assert_eq!(screen.content_rect(), LayoutRect { left: 24, top: 24, right: 528, bottom });
        assert_eq!(screen.centre_x(), 276);
        assert_eq!(screen.footer_top(), bottom);
        assert_eq!(screen.body_bottom(), bottom);
    }
}

#[test]
fn orientation_rotates_each_edge_and_keeps_the_footer_at_the_bottom() {
    const PORTRAIT: Screen = Screen {
        safe: Insets { top: 10, right: 20, bottom: 30, left: 40 },
        footer: FooterPolicy::ButtonHints,
        ..A4
    };
    const ORIENTED: [Screen; 3] = [
        Orientation::Portrait.screen(PORTRAIT),
        Orientation::LandscapeCcw.screen(PORTRAIT),
        Orientation::LandscapeCw.screen(PORTRAIT),
    ];

    assert_eq!(ORIENTED[0], PORTRAIT);
    assert_eq!(ORIENTED[1].content_rect(), LayoutRect { left: 10, top: 20, right: 738, bottom: 468 });
    assert_eq!(ORIENTED[2].content_rect(), LayoutRect { left: 30, top: 40, right: 758, bottom: 488 });
    assert_eq!(ORIENTED[1].centre_x(), 374);
    assert_eq!(ORIENTED[2].centre_x(), 394);
    assert_eq!(ORIENTED[1].footer_top(), 468);
    assert_eq!(ORIENTED[2].footer_top(), 488);
    for landscape in &ORIENTED[1..] {
        assert!(landscape.is_valid());
        assert_eq!((landscape.width, landscape.height), (768, 552));
    }
}

#[test]
fn geometry_requires_a_non_empty_body() {
    let smallest_body = Screen {
        width: 1,
        height: 45,
        safe: Insets::ZERO,
        footer: FooterPolicy::ButtonHints,
    };
    assert!(smallest_body.is_valid());
    assert_eq!(smallest_body.body_bottom(), 1);

    let no_footer = Screen { footer: FooterPolicy::None, ..smallest_body };
    let invalid = [
        Screen { width: 0, ..no_footer },
        Screen { height: 0, ..no_footer },
        Screen { safe: Insets { left: 1, ..Insets::ZERO }, ..no_footer },
        Screen { safe: Insets { top: 45, ..Insets::ZERO }, ..no_footer },
        Screen { width: 10, safe: Insets { left: 6, right: 6, ..Insets::ZERO }, ..no_footer },
        Screen { safe: Insets { right: 1, left: u16::MAX, ..Insets::ZERO }, ..no_footer },
        Screen { safe: Insets { top: u16::MAX, bottom: 1, ..Insets::ZERO }, ..no_footer },
        Screen { height: 44, ..smallest_body },
        Screen { safe: Insets { bottom: 2, ..Insets::ZERO }, ..smallest_body },
        Screen { height: u16::MAX, safe: Insets { bottom: u16::MAX, ..Insets::ZERO }, ..smallest_body },
    ];
    for screen in invalid {
        assert!(!screen.is_valid(), "{screen:?}");
        let rect = screen.content_rect();
        assert!(rect.left <= screen.centre_x() && screen.centre_x() <= rect.right);
        assert!(rect.right <= screen.width);
        assert!(rect.top <= rect.bottom);
        assert!(rect.bottom <= screen.height);
        assert_eq!(screen.footer_top(), rect.bottom);
        assert_eq!(screen.body_bottom(), rect.bottom);
    }
}
