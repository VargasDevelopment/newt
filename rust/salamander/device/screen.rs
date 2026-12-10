// SPDX-License-Identifier: MIT

/// Pixels to keep clear at each edge of the logical screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Insets {
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
    pub left: u16,
}

impl Insets {
    pub const ZERO: Self = Self { top: 0, right: 0, bottom: 0, left: 0 };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FooterPolicy {
    ButtonHints,
    None,
}

impl FooterPolicy {
    /// Rows reserved at the bottom of the safe area.
    pub const fn height(self) -> u16 {
        match self {
            Self::ButtonHints => 44,
            Self::None => 0,
        }
    }
}

/// Bounds in logical pixels with exclusive right and bottom edges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutRect {
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

/// Layout geometry in its current orientation, measured from the top left.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Screen {
    pub width: u16,
    pub height: u16,
    pub safe: Insets,
    pub footer: FooterPolicy,
}

impl Screen {
    /// The insets and footer leave a non-empty body.
    pub const fn is_valid(self) -> bool {
        let rect = self.content_rect();
        rect.left < rect.right && rect.top < rect.bottom
    }

    /// Horizontal midpoint of the safe area, rounded down.
    pub const fn centre_x(self) -> u16 {
        let (left, right) = inset_bounds(self.width, self.safe.left, self.safe.right);
        left.midpoint(right)
    }

    /// The safe area above any reserved footer. If the insets or footer use up
    /// an axis, its span collapses to an empty span within the screen.
    pub const fn content_rect(self) -> LayoutRect {
        let (left, right) = inset_bounds(self.width, self.safe.left, self.safe.right);
        let bottom_inset = self.safe.bottom.saturating_add(self.footer.height());
        let (top, bottom) = inset_bounds(self.height, self.safe.top, bottom_inset);
        LayoutRect { left, top, right, bottom }
    }

    /// First row reserved for the footer, or the safe bottom edge without one.
    pub const fn footer_top(self) -> u16 {
        self.content_rect().bottom
    }

    /// Exclusive bottom of the body, before the footer.
    pub const fn body_bottom(self) -> u16 {
        self.footer_top()
    }
}

const fn inset_bounds(size: u16, start: u16, end: u16) -> (u16, u16) {
    let start = if start > size { size } else { start };
    (start, start + (size - start).saturating_sub(end))
}
