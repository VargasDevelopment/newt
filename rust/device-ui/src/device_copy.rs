// SPDX-License-Identifier: MIT
//! Copy that names the device. Every line that says "X3" is spliced here with
//! Salamander's name at compile time, so the X3 image holds the same bytes as
//! a literal, and host tests can splice the same lines for another device.
pub use crate::named_copy;
pub use salamander_device::{DEVICE_NAME, DEVICE_SHORT_NAME};

/// A line of copy naming the device once, between `before` and `after`.
#[derive(Clone, Copy, Debug)]
pub struct NamedCopy {
    pub before: &'static str,
    pub after: &'static str,
}

impl NamedCopy {
    pub const fn len(self, name: &str) -> usize {
        self.before.len() + name.len() + self.after.len()
    }

    /// The line's bytes for `name`. `N` must be `self.len(name)`.
    pub const fn bytes<const N: usize>(self, name: &str) -> [u8; N] {
        let parts = [self.before.as_bytes(), name.as_bytes(), self.after.as_bytes()];
        let mut out = [0; N];
        let (mut part, mut at) = (0, 0);
        while part < parts.len() {
            let mut i = 0;
            while i < parts[part].len() {
                out[at] = parts[part][i];
                (at, i) = (at + 1, i + 1);
            }
            part += 1;
        }
        assert!(at == N);
        out
    }
}

/// `copy` spliced with the constant `name` at compile time, as `&'static str`.
#[macro_export]
macro_rules! named_copy {
    ($copy:expr, $name:expr) => {{
        const BYTES: [u8; $copy.len($name)] = $copy.bytes($name);
        // Spliced `str`s are always UTF-8: the empty arm is unreachable.
        const TEXT: &str = match ::core::str::from_utf8(&BYTES) {
            Ok(text) => text,
            Err(_) => "",
        };
        TEXT
    }};
}

const fn line(before: &'static str, after: &'static str) -> NamedCopy {
    NamedCopy { before, after }
}

pub const ABOUT_TITLE: NamedCopy = line("About your ", "");
/// Spliced with `DEVICE_NAME`; every other line takes `DEVICE_SHORT_NAME`.
pub const ABOUT_HEADING: NamedCopy = line("Newt for ", "");
pub const STAYS_UNLESS_REPLACED: NamedCopy = line(
    "Newt stays on this ",
    " unless the other firmware replaces it. To return to Newt, visit readnewt.com/install.",
);
pub const STAYS_UNLESS_UPDATED: NamedCopy = line(
    "Newt stays on this ",
    " unless that firmware updates over it. To come back, install newt.bin from that firmware or a computer.",
);
pub const TOO_LARGE: NamedCopy =
    line("Nothing was changed. The file is too large for this ", ", or it changed after Newt listed it.");
pub const NOT_AN_APP: NamedCopy = line("Nothing was changed. The file is not a complete ", " app.");
pub const KEEP_POWERED: NamedCopy = line("Do not turn off the ", " or remove the card.");
pub const INSERT_CARD: &str = "Insert the SD card, then try again.";
pub const WIFI_UNCONFIRMED: NamedCopy =
    line("Not confirmed. After restart the ", " may use the old or the new setting.");
pub const CHECK_UPDATES: &[u8] = if cfg!(feature = "a4") { b"Check for updates" }
    else { b"Check GitHub for updates" };
pub const SAVE_TO_CHECK: &[u8] = if cfg!(feature = "a4") { b"Save a Wi-Fi network to check for updates." }
    else { b"Save a Wi-Fi network to check GitHub for updates." };
pub const LATEST_RUNNING: NamedCopy = if cfg!(feature = "a4") { line("No newer Newt. This ", " has ") }
    else { line("No newer Newt on GitHub. This ", " has ") };
pub const PANEL_UNVERIFIED: NamedCopy = line("", " / unverified");
pub const PANEL_INCONCLUSIVE: NamedCopy = line("", " / panel probe inconclusive");
pub const PANEL_UC8279: NamedCopy = line("", " / UC8279 detected");
pub const PANEL_UC8253: NamedCopy = line("", " / UC8253 assumed");
pub const VISIT_ENDED: NamedCopy = line("Your Newt ended this visit. Check Books on your ", ".");
pub const NOT_FIRMWARE: NamedCopy = line("This file is not ", " firmware.");
pub const BUILD_RUNNING: NamedCopy = line(". This ", " has ");
pub const THEN_RESTARTS: NamedCopy = line("Newt stays installed. The ", " then restarts into the new firmware. ");
/// Ends "This replaces CrossPoint" and its siblings.
pub const ON_THIS: NamedCopy = line(" on this ", ".");
pub const ON_THIS_UNTIL_COPIED: NamedCopy =
    line(" on this ", ". To install it again later, copy its .bin file to /Newt/Update/.");
pub const REPLACES_SPARE_NEWT: NamedCopy = line("It replaces the spare copy of Newt on this ", ".");
pub const REPLACES_DAMAGED: NamedCopy = line("It replaces the damaged spare firmware on this ", ".");

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::format;

    const SHORT_LINES: [NamedCopy; 20] = [
        ABOUT_TITLE, STAYS_UNLESS_REPLACED, STAYS_UNLESS_UPDATED, TOO_LARGE,
        NOT_AN_APP, KEEP_POWERED, WIFI_UNCONFIRMED, LATEST_RUNNING, PANEL_UNVERIFIED,
        PANEL_INCONCLUSIVE, PANEL_UC8279, PANEL_UC8253, VISIT_ENDED,
        NOT_FIRMWARE, BUILD_RUNNING, THEN_RESTARTS, ON_THIS, ON_THIS_UNTIL_COPIED,
        REPLACES_SPARE_NEWT, REPLACES_DAMAGED,
    ];

    #[test]
    fn x3_lines_keep_their_exact_bytes() {
        assert_eq!(named_copy!(ABOUT_TITLE, DEVICE_SHORT_NAME), "About your X3");
        assert_eq!(named_copy!(ABOUT_HEADING, DEVICE_NAME), "Newt for Xteink X3");
        assert_eq!(
            named_copy!(STAYS_UNLESS_REPLACED, DEVICE_SHORT_NAME),
            "Newt stays on this X3 unless the other firmware replaces it. To return to Newt, visit readnewt.com/install."
        );
        assert_eq!(
            named_copy!(STAYS_UNLESS_UPDATED, DEVICE_SHORT_NAME),
            "Newt stays on this X3 unless that firmware updates over it. To come back, install newt.bin from that firmware or a computer."
        );
        assert_eq!(
            named_copy!(TOO_LARGE, DEVICE_SHORT_NAME),
            "Nothing was changed. The file is too large for this X3, or it changed after Newt listed it."
        );
        assert_eq!(named_copy!(NOT_AN_APP, DEVICE_SHORT_NAME), "Nothing was changed. The file is not a complete X3 app.");
        assert_eq!(named_copy!(KEEP_POWERED, DEVICE_SHORT_NAME), "Do not turn off the X3 or remove the card.");
        assert_eq!(
            named_copy!(WIFI_UNCONFIRMED, DEVICE_SHORT_NAME),
            "Not confirmed. After restart the X3 may use the old or the new setting."
        );
        assert_eq!(named_copy!(LATEST_RUNNING, DEVICE_SHORT_NAME), "No newer Newt on GitHub. This X3 has ");
        assert_eq!(named_copy!(PANEL_UNVERIFIED, DEVICE_SHORT_NAME), "X3 / unverified");
        assert_eq!(named_copy!(PANEL_INCONCLUSIVE, DEVICE_SHORT_NAME), "X3 / panel probe inconclusive");
        assert_eq!(named_copy!(PANEL_UC8279, DEVICE_SHORT_NAME), "X3 / UC8279 detected");
        assert_eq!(named_copy!(PANEL_UC8253, DEVICE_SHORT_NAME), "X3 / UC8253 assumed");
        assert_eq!(
            named_copy!(VISIT_ENDED, DEVICE_SHORT_NAME),
            "Your Newt ended this visit. Check Books on your X3."
        );
        assert_eq!(named_copy!(NOT_FIRMWARE, DEVICE_SHORT_NAME), "This file is not X3 firmware.");
        assert_eq!(named_copy!(BUILD_RUNNING, DEVICE_SHORT_NAME), ". This X3 has ");
        assert_eq!(
            named_copy!(THEN_RESTARTS, DEVICE_SHORT_NAME),
            "Newt stays installed. The X3 then restarts into the new firmware. "
        );
        assert_eq!(named_copy!(ON_THIS, DEVICE_SHORT_NAME), " on this X3.");
        assert_eq!(
            named_copy!(ON_THIS_UNTIL_COPIED, DEVICE_SHORT_NAME),
            " on this X3. To install it again later, copy its .bin file to /Newt/Update/."
        );
        assert_eq!(
            named_copy!(REPLACES_SPARE_NEWT, DEVICE_SHORT_NAME),
            "It replaces the spare copy of Newt on this X3."
        );
        assert_eq!(
            named_copy!(REPLACES_DAMAGED, DEVICE_SHORT_NAME),
            "It replaces the damaged spare firmware on this X3."
        );
    }

    #[test]
    fn another_device_never_reads_x3() {
        use salamander_device::a4::{DEVICE_NAME as A4_NAME, DEVICE_SHORT_NAME as A4};
        assert_eq!(named_copy!(KEEP_POWERED, A4), "Do not turn off the A4 or remove the card.");
        assert_eq!(named_copy!(ABOUT_HEADING, A4_NAME), "Newt for EEGO A4");
        for copy in SHORT_LINES {
            let line = format!("{}{A4}{}", copy.before, copy.after);
            assert!(line.contains(A4) && !line.contains("X3"), "{line}");
        }
    }
}
