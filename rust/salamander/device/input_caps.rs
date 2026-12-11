// SPDX-License-Identifier: MIT
use crate::{FooterPolicy, Screen};

/// Semantic actions with a physical button source. Power is reserved for sleep/wake.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ButtonSet(u8);

impl ButtonSet {
    pub const PREVIOUS: Self = Self(1 << 0);
    pub const NEXT: Self = Self(1 << 1);
    pub const ACTIVATE: Self = Self(1 << 2);
    pub const BACK: Self = Self(1 << 3);
    pub const READ: Self = Self(1 << 4);
    pub const SLEEP: Self = Self(1 << 5);
    pub const EMPTY: Self = Self(0);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, buttons: Self) -> bool {
        self.0 & buttons.0 == buttons.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HintPlacement {
    /// Logical x coordinates in Back, Activate, Previous, Next order.
    Rail { centres: [i16; 4] },
    None,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TouchCaps {
    pub contacts: u8,
    pub wake: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputCaps {
    pub buttons: ButtonSet,
    pub hints: HintPlacement,
    pub touch: Option<TouchCaps>,
    pub home_key: bool,
}

impl InputCaps {
    pub const fn has_touch(&self) -> bool {
        matches!(self.touch, Some(TouchCaps { contacts: 1.., .. }))
    }

    /// Whether copy should teach touch instead of naming buttons: the device
    /// has a touch panel and no hint rail pointing at its buttons.
    pub const fn touch_first(&self) -> bool {
        self.has_touch() && matches!(self.hints, HintPlacement::None)
    }

    pub const fn is_valid(&self) -> bool {
        if matches!(self.touch, Some(TouchCaps { contacts: 0, .. })) {
            return false;
        }
        match self.hints {
            HintPlacement::None => true,
            HintPlacement::Rail { centres: [a, b, c, d] } => 0 <= a && a < b && b < c && c < d,
        }
    }

    pub const fn is_valid_for(&self, screen: Screen) -> bool {
        match self.hints {
            HintPlacement::Rail { .. } => self.rail_centres(screen).is_some(),
            HintPlacement::None => self.is_valid() && screen.is_valid()
                && matches!(screen.footer, FooterPolicy::None),
        }
    }

    /// Centres for a valid, drawable rail on this screen.
    pub const fn rail_centres(&self, screen: Screen) -> Option<[i16; 4]> {
        let content = screen.content_rect();
        match (self.hints, screen.footer) {
            (HintPlacement::Rail { centres }, FooterPolicy::ButtonHints)
                if self.is_valid()
                    && content.top < content.bottom
                    && content.left <= centres[0] as u16
                    && (centres[3] as u16) < content.right =>
            {
                Some(centres)
            }
            _ => None,
        }
    }
}

/// The input currently leading navigation and its visual affordances.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum InteractionModality {
    #[default]
    ButtonNavigation,
    TouchDirect,
}

/// Button-led devices statically render focus and carry no runtime state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RuntimeModality([InteractionModality; crate::INPUT_CAPS.touch_first() as usize]);

impl RuntimeModality {
    #[inline(always)]
    pub const fn new(modality: InteractionModality) -> Self {
        Self([modality; crate::INPUT_CAPS.touch_first() as usize])
    }

    #[inline(always)]
    pub const fn from_touch_ready(ready: bool) -> Self {
        Self::new(if ready { InteractionModality::TouchDirect } else { InteractionModality::ButtonNavigation })
    }

    #[inline(always)]
    pub const fn shows_navigation_focus(self) -> bool {
        match self.0.first() {
            Some(InteractionModality::TouchDirect) => false,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x3::{INPUT_CAPS, SCREEN};

    #[test]
    fn runtime_modality_follows_device_capability_and_touch_health() {
        let touch_first = crate::INPUT_CAPS.touch_first();
        assert_eq!(core::mem::size_of::<RuntimeModality>(), usize::from(touch_first));
        assert!(RuntimeModality::from_touch_ready(false).shows_navigation_focus());
        assert_eq!(RuntimeModality::from_touch_ready(true).shows_navigation_focus(), !touch_first);
    }

    #[test]
    fn x3_has_six_button_actions_and_no_touch() {
        for button in [
            ButtonSet::PREVIOUS, ButtonSet::NEXT, ButtonSet::ACTIVATE,
            ButtonSet::BACK, ButtonSet::READ, ButtonSet::SLEEP,
        ] {
            assert!(INPUT_CAPS.buttons.contains(button));
        }
        assert_eq!(INPUT_CAPS.rail_centres(SCREEN), Some([95, 201, 331, 437]));
        assert_eq!(INPUT_CAPS.touch, None);
        assert!(!INPUT_CAPS.home_key);
        assert!(!INPUT_CAPS.touch_first());
    }

    #[test]
    fn a4_has_touch_and_side_buttons_without_a_rail() {
        let (caps, screen) = (crate::a4::INPUT_CAPS, crate::a4::SCREEN);
        assert!(caps.is_valid_for(screen));
        assert!(!caps.buttons.contains(ButtonSet::BACK));
        assert_eq!(caps.rail_centres(screen), None);
        assert!(caps.touch_first());
        // Touch alongside a hint rail still teaches the buttons the rail labels.
        assert!(!InputCaps { touch: caps.touch, ..INPUT_CAPS }.touch_first());
    }

    #[test]
    fn invalid_contacts_centres_and_footer_pairs_are_rejected() {
        let bad_touch = InputCaps { touch: Some(TouchCaps { contacts: 0, wake: true }), ..INPUT_CAPS };
        assert!(!bad_touch.is_valid());
        for centres in [[-1, 201, 331, 437], [95, 95, 331, 437], [95, 201, 437, 331]] {
            let caps = InputCaps { hints: HintPlacement::Rail { centres }, ..INPUT_CAPS };
            assert!(!caps.is_valid());
        }
        let outside = InputCaps { hints: HintPlacement::Rail { centres: [95, 201, 331, 528] }, ..INPUT_CAPS };
        assert!(!outside.is_valid_for(SCREEN));
        for safe in [
            crate::Insets { left: 96, ..crate::Insets::ZERO },
            crate::Insets { right: 91, ..crate::Insets::ZERO },
        ] {
            assert!(!INPUT_CAPS.is_valid_for(Screen { safe, ..SCREEN }));
        }
        assert!(!INPUT_CAPS.is_valid_for(Screen { footer: FooterPolicy::None, ..SCREEN }));
        assert!(!InputCaps { hints: HintPlacement::None, ..INPUT_CAPS }.is_valid_for(SCREEN));
    }
}
