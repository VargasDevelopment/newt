//! Books' shelf layout: the X3's exact coordinates, and A4 cards that fit.
use crate::COVER_WIDTH;
use crate::shelf_layout::{COUNTER_HEIGHT, SHELF, ShelfLayout, TITLE_BAND_BOTTOM};
use newt_system_ui::{Card, SYSTEM_CARD};

/// The system card on each A4 screen: 552×768, 28 px side insets, the 64 px
/// bar under the safe top and 30 px above the footer or safe bottom.
const A4_CARDS: [(&str, Card); 3] = [
    ("button hints", Card { x: 28, y: 64, width: 496, height: 630 }),
    ("no footer", Card { x: 28, y: 64, width: 496, height: 674 }),
    // Bezel insets: top 24, right 24, bottom 8, left 24.
    ("no footer, insets", Card { x: 52, y: 88, width: 448, height: 642 }),
];

#[test]
fn x3_shelf_keeps_its_coordinates() {
    assert_eq!(SYSTEM_CARD, Card { x: 28, y: 64, width: 472, height: 654 });
    assert_eq!(
        SHELF,
        ShelfLayout {
            left: 50,
            width: 428,
            counter_top: 90,
            grid_left: 74,
            grid_top: 138,
            rule_top: 604,
            title_top: 616,
            title_bottom: 704,
            noted_title_bottom: 673,
            note_top: 679,
            body_top: 655,
            text_bottom: 717,
        }
    );
    assert_eq!([0, 1, 2, 3].map(|slot| SHELF.origin(slot)), [(74, 138), (310, 138), (74, 370), (310, 370)]);
    assert_eq!(SHELF.right(), 478);
    assert_eq!(SHELF.details_clear(), 101);
}

#[test]
fn a4_shelf_centres_and_fits_its_card() {
    for (name, card) in A4_CARDS {
        let s = ShelfLayout::new(card);
        let centre = card.x + card.width / 2;
        assert_eq!(centre, 276, "{name}");
        let (left, _) = s.origin(0);
        let (right, _) = s.origin(1);
        assert_eq!(left + right + COVER_WIDTH, 2 * centre, "{name}: grid centred");
        assert_eq!(s.left + s.right(), 2 * centre, "{name}: text centred");
        let (_, last_row) = s.origin(2);
        // Focus ring under the counter and the title's descenders (39 px
        // under its top, 20 px into the card); the title band above the rule.
        assert!(s.grid_top - 5 >= s.counter_top + COUNTER_HEIGHT && s.grid_top - 5 >= card.y + 20 + 39, "{name}");
        assert!(last_row + TITLE_BAND_BOTTOM <= s.rule_top, "{name}");
        // The focus arrow and the 192 px title band stay off the side borders.
        assert!(left - 24 > card.x && right - 24 + 192 < card.x + card.width - 1, "{name}");
        // Text stays off the border on the card's last row: two 21 px lines
        // of the empty shelf's paragraph, the 18 px note, and the title.
        assert_eq!(s.text_bottom, card.y + card.height - 1, "{name}");
        assert!(s.body_top + 30 + 26 <= s.text_bottom, "{name}");
        assert!(s.note_top + 22 <= s.text_bottom, "{name}");
        assert!(s.noted_title_bottom <= s.note_top && s.title_bottom <= s.text_bottom, "{name}");
        // Moving focus clears the title and note, but not the border.
        let cleared = s.title_top + s.details_clear();
        assert!(s.title_bottom.max(s.note_top + 22) <= cleared && cleared <= s.text_bottom, "{name}");
    }
}

#[test]
fn any_card_keeps_the_rule_under_the_grid() {
    for card in [
        Card { x: 0, y: 0, width: 1, height: 1 },
        Card { x: 0, y: 0, width: 0, height: 0 },
        Card { x: 3, y: 7, width: 97, height: 301 },
        Card { x: 28, y: 64, width: 4000, height: 4000 },
    ] {
        let s = ShelfLayout::new(card);
        let (_, last_row) = s.origin(3);
        assert!(s.rule_top >= last_row + TITLE_BAND_BOTTOM, "{card:?}");
        assert!(s.title_bottom <= s.text_bottom && s.noted_title_bottom <= s.text_bottom, "{card:?}");
        assert!(s.details_clear() >= 0, "{card:?}");
        assert!(s.width >= 0, "{card:?}");
    }
}
