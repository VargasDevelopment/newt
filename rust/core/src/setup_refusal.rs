// SPDX-License-Identifier: MIT
//! Frame computer setup requests outside Quick start without buffering them.

const SILENCE_MS: u32 = 1_000;

/// The HWCDC queue can lose the newline when it fills.
pub fn line_expired(now: u32, last_byte: u32) -> bool {
    now.wrapping_sub(last_byte) >= SILENCE_MS
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Line {
    #[default]
    Start,
    Console,
    Setup,
}

#[derive(Default)]
pub struct Framing {
    line: Line,
    last_byte: u32,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Route {
    Console,
    Discard,
    Refuse,
}

impl Framing {
    pub fn expire(&mut self, now: u32) -> bool {
        line_expired(now, self.last_byte)
            && core::mem::take(&mut self.line) == Line::Setup
    }

    pub fn push(&mut self, byte: u8, now: u32) -> Route {
        self.last_byte = now;
        if self.line == Line::Start {
            self.line = if byte == b'{' { Line::Setup } else { Line::Console };
        }
        let setup = self.line == Line::Setup;
        if byte == b'\n' {
            self.line = Line::Start;
            if setup { return Route::Refuse; }
        }
        if setup { Route::Discard } else { Route::Console }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_finishes_setup_once() {
        let mut framing = Framing::default();
        for byte in b"{\"newt\":\"setup\"}" {
            assert_eq!(framing.push(*byte, 0), Route::Discard);
        }
        assert_eq!(framing.push(b'\n', 5), Route::Refuse);
        assert!(!framing.expire(1_005));
    }

    #[test]
    fn dropped_newline_expires_one_second_after_last_byte() {
        let mut framing = Framing::default();
        assert_eq!(framing.push(b'{', u32::MAX - 150), Route::Discard);
        assert!(!framing.expire(u32::MAX - 100));
        assert_eq!(framing.push(b'"', u32::MAX - 99), Route::Discard);
        assert!(!framing.expire(899));
        assert!(framing.expire(900));
        assert!(!framing.expire(901));
        assert_eq!(framing.push(b'N', 902), Route::Console);
    }

    #[test]
    fn console_bytes_pass_through_and_silence_never_refuses_them() {
        let mut framing = Framing::default();
        for byte in b"N1 HELLO\nN1 {" {
            assert_eq!(framing.push(*byte, 0), Route::Console);
        }
        assert!(!framing.expire(1_000));
        assert_eq!(framing.push(b'{', 1_001), Route::Discard);
    }
}
