// SPDX-License-Identifier: MIT
//! What the device is, as plain data Newt may read. No natives: shared crates
//! depend on this, never on Salamander's native crates. The X3 is the only
//! device; real interfaces wait for a second one (#292).
#![no_std]
#![forbid(unsafe_code)]

/// An e-ink panel as its controller scans it: `native_height` rows of
/// `native_width` one-bit pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Display {
    pub native_width: usize,
    pub native_height: usize,
}

/// The Xteink X3 panel. Newt draws it portrait, a quarter turn from native.
pub const DISPLAY: Display = Display { native_width: 792, native_height: 528 };

// Orientations are named by the settings contract's ids
// (`newt_core::settings_contract`). Shared code knows only those ids and their
// names; what an orientation means on this device lives here.

/// The orientation a new X3 reads in.
pub const DEFAULT_ORIENTATION: &str = "landscape-ccw";

/// What a reader notices when holding the X3 in an orientation, added after
/// the shared description of its pages: "Wide pages, buttons right." Never a
/// choice's name. An orientation not listed has no note.
pub const ORIENTATION_NOTES: [(&str, &str); 2] = [
    ("landscape-ccw", "buttons right"),
    ("landscape-cw", "buttons left"),
];
