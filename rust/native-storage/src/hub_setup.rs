// SPDX-License-Identifier: MIT

//! The private setup file shared by delivery methods. It carries an
//! trust profile and a one-time invite, never collection keys.
use newt_core::hub_time::{OFFICIAL_HOST, OFFICIAL_ORIGIN};
use newt_hub_protocol::{device::credentials::Trust, wire::{self, Codec, Form, MAX_ORIGIN, V1Bounds}};
use zeroize::Zeroizing;

use crate::{Error, Kind, Native, Open};

pub const MAX_BYTES: usize = 512;
pub(crate) const CARD_PATH: &core::ffi::CStr = c"/newt-sd/Newt/Sync/newt-sync.txt";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadError {
    Missing,
    Invalid,
    Card,
}

/// Read the SD delivery, leaving the file in place until activation is
/// verified. The text invite stays in the caller's scratch until it is wiped
/// or dropped, so the network boot must dispose of it before restarting.
/// Other delivery methods can pass their own bytes to `Setup::decode`.
pub fn read_card<'a>(
    native: &mut impl Native,
    bytes: &'a mut Zeroizing<[u8; MAX_BYTES + 1]>,
) -> Result<Setup<'a>, ReadError> {
    let fd = native.open_cstr(CARD_PATH, Open::ReadNonblock).map_err(|error| {
        if error == Error::Missing { ReadError::Missing } else { ReadError::Card }
    })?;
    let length = read_bounded(native, fd, bytes);
    native.close(fd).map_err(|_| ReadError::Card)?;
    Setup::decode(&bytes[..length?]).ok_or(ReadError::Invalid)
}

/// Only delete the delivery that this setup actually used. A replacement file
/// on a different card or copied in the meantime is left for its own setup.
pub fn remove_card(native: &mut impl Native, used: &[u8; 32]) -> bool {
    let mut bytes = Zeroizing::new([0; MAX_BYTES + 1]);
    match read_card(native, &mut bytes) {
        Err(ReadError::Missing) => true,
        Ok(setup) if newt_hub_protocol::crypto::sha256(setup.invite()) == *used => {
            native.unlink("/newt-sd/Newt/Sync/newt-sync.txt").is_ok()
        }
        _ => false,
    }
}

fn read_bounded(
    native: &mut impl Native,
    fd: i32,
    bytes: &mut [u8; MAX_BYTES + 1],
) -> Result<usize, ReadError> {
    let info = native.fstat(fd).map_err(|_| ReadError::Card)?;
    if info.kind != Kind::Regular || !(1..=MAX_BYTES as i64).contains(&info.size) {
        return Err(ReadError::Invalid);
    }
    let mut length = 0;
    while length < bytes.len() {
        let remaining = &mut bytes[length..];
        match native.read(fd, remaining) {
            Ok(0) if length == info.size as usize => return Ok(length),
            Ok(0) => return Err(ReadError::Invalid),
            Ok(n) if n <= remaining.len() => length += n,
            _ => return Err(ReadError::Card),
        }
    }
    Err(ReadError::Invalid)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    First,
    Join,
}

/// Syntax and endpoint trust are validated here. Only the authenticated Hub can
/// establish invite validity; an invite to join still needs both approvals.
pub struct Setup<'a> {
    purpose: Purpose,
    origin: &'a str,
    trust: Trust,
    invite: Zeroizing<[u8; 32]>,
}

impl<'a> Setup<'a> {
    /// Five lines: version, purpose, HTTPS origin, trust profile, invite. A file
    /// copied via a text editor can use either LF or CRLF.
    pub fn decode(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut lines = core::str::from_utf8(bytes).ok()?.lines();
        if lines.next()? != "newt-sync 1" {
            return None;
        }
        let purpose = match lines.next()? {
            "first" => Purpose::First,
            "join" => Purpose::Join,
            _ => return None,
        };
        let origin = lines.next()?;
        let trust = match lines.next()? {
            "ca" if origin == OFFICIAL_ORIGIN => Trust::Ca,
            text => {
                let mut pin = [0; 32];
                hex(text, &mut pin)?;
                Trust::Pin(pin)
            }
        };
        // Check with the same canonical trust form used in the transcript.
        write_trust(origin, &trust, &mut [0; MAX_ORIGIN + 40])?;
        let mut invite = Zeroizing::new([0; 32]);
        hex(lines.next()?, &mut invite)?;
        if *invite == [0; 32] || lines.next().is_some() {
            return None;
        }
        Some(Self { purpose, origin, trust, invite })
    }

    pub fn purpose(&self) -> Purpose {
        self.purpose
    }

    pub fn origin(&self) -> &str {
        self.origin
    }

    pub fn trust(&self) -> Trust {
        self.trust
    }

    pub fn invite(&self) -> &[u8; 32] {
        &self.invite
    }

    pub fn trust_descriptor<'b>(&self, output: &'b mut [u8]) -> Option<&'b [u8]> {
        write_trust(self.origin, &self.trust, output)
    }
}

pub fn write_trust<'a>(origin: &str, trust: &Trust, output: &'a mut [u8]) -> Option<&'a [u8]> {
    let codec = Codec::new(&V1Bounds, |_| Err(wire::Unavailable));
    match trust {
        Trust::Pin(pin) => wire::encode(&codec, Form::PinTrust, output, |out| {
            out.array(3)?;
            out.uint(Form::PinTrust as u64)?;
            out.text(origin)?;
            out.bytes(pin)
        }),
        Trust::Ca if origin == OFFICIAL_ORIGIN => wire::encode(&codec, Form::CaTrust, output, |out| {
            out.array(2)?;
            out.uint(Form::CaTrust as u64)?;
            out.text(OFFICIAL_HOST)
        }),
        Trust::Ca => return None,
    }.ok()
}

fn hex(text: &str, output: &mut [u8; 32]) -> Option<()> {
    if text.len() != 2 * output.len() {
        return None;
    }
    for (pair, byte) in text.as_bytes().chunks_exact(2).zip(output) {
        *byte = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(())
}

fn digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
