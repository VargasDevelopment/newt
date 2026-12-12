// SPDX-License-Identifier: MIT
//! Online firmware release check and download policy. MIT. Only short loans over caller-supplied transient regions.
#![forbid(unsafe_code)]
use core::ffi::CStr;
use crate::update_manifest::{UpdateManifest, parse_update_manifest, semver2_compare, semver2_valid};
#[path = "update_online/check.rs"]
mod check;
pub use check::{fetch_online_update, fetch_online_update_with_http};
#[cfg(test)]
#[path = "update_online/loan_tests.rs"]
mod loan_tests;
#[cfg(test)]
#[path = "update_online/test_builds_tests.rs"]
mod test_builds_tests;

pub const URL_BYTES: usize = 2048;
pub const READ_BYTES: usize = 2048;
pub const USABLE_SLOT_BYTES: u32 = salamander_device::CURRENT.slots.usable_bytes;
pub const SLOT_HEAD_BYTES: u32 = 512;

/// The Developer page's Test builds choice. On, the check reads this target's
/// test pointer manifest; a stable release still outranks its own pre-release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum TestBuilds { #[default] Off, On }
impl TestBuilds {
    const fn pointer_file(self) -> &'static [u8] {
        match self { Self::Off => b"stable.manifest", Self::On => b"test.manifest" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OnlineCheck { Joining, Looking, Downloading, Ready, Latest, NoNetwork, NoJoin, Unreachable, NoRelease, WrongFile, Interrupted, CardFailed, ReturnIncompatible, CheckAgain, WrongDevice(Option<salamander_device::Target>) }
impl OnlineCheck {
    pub fn running(self) -> bool {
        matches!(self, Self::Joining | Self::Looking | Self::Downloading)
    }

    /// Keep existing DEV USB result codes independent of the enum layout.
    pub fn diagnostic_code(self) -> u8 {
        match self {
            Self::Joining => 0,
            Self::Looking => 1,
            Self::Downloading => 2,
            Self::Ready => 3,
            Self::Latest => 4,
            Self::NoNetwork => 5,
            Self::NoJoin => 6,
            Self::Unreachable => 7,
            Self::NoRelease => 8,
            Self::WrongFile => 9,
            Self::Interrupted => 10,
            Self::CardFailed => 11,
            Self::ReturnIncompatible => 12,
            Self::CheckAgain => 13,
            Self::WrongDevice(_) => 14,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct HttpHead { pub status: i32, pub length: i64, pub location_cut: bool, pub date: u32 }
impl Default for HttpHead { fn default() -> Self { Self { status: 0, length: -1, location_cut: false, date: 0 } } }

/// Client enforces its deadline on every open/read, including slow calls.
/// The borrowed clock replaces the client's platform clock, not policy timing.
pub trait Clock { fn millis(&mut self) -> u32; }
pub trait Http {
    fn limit(&mut self, milliseconds: u32, clock: &mut dyn Clock);
    /// Location is NUL-terminated unless location_cut; no source loan is retained.
    fn open(&mut self, url: &CStr, head: &mut HttpHead, location: &mut [u8; URL_BYTES], clock: &mut dyn Clock) -> bool;
    /// Return a count within the lent slice, zero EOF, or negative failure.
    fn read(&mut self, bytes: &mut [u8], clock: &mut dyn Clock) -> i32;
    fn close(&mut self);
}
pub trait CardDownload {
    /// Remove the previous manifest; create/truncate the image for this attempt.
    fn begin(&mut self) -> bool;
    fn write(&mut self, bytes: &[u8]) -> bool;
    /// Sync/close image, then write/sync/close manifest last. False is a failure,
    /// not authority for the policy to erase or retry this possibly durable pair.
    fn finish(&mut self, manifest: &[u8]) -> bool;
    /// A return offer is usable only after its target-bound sidecar is durable.
    /// A port must explicitly confirm that capability or refuse.
    fn finish_return(&mut self, manifest: &[u8], authorization: &crate::official_return::ReturnAuthorization) -> bool;
    fn abort(&mut self);
}
pub trait Hash {
    fn start(&mut self) -> bool;
    fn update(&mut self, bytes: &[u8]) -> bool;
    fn finish(&mut self, digest: &mut [u8; 32]) -> bool;
}
pub trait Progress { fn report(&mut self, done: u32, total: u32); }

/// Descriptors only: no Default/constructor that creates an owned Work.
/// Owner supplies its existing regions and fresh manifest length in place.
pub struct OnlineWork<'a> {
    pub url: &'a mut [u8; URL_BYTES],
    pub location: &'a mut [u8; URL_BYTES],
    pub manifest: &'a mut [u8; crate::update_manifest::MAX_BYTES],
    pub manifest_length: &'a mut usize,
    pub buffer: &'a mut [u8; READ_BYTES],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyEnd { Whole, TooLong, Broken, Refused }

fn write_https_url(out: &mut [u8; URL_BYTES], parts: &[&[u8]]) -> bool {
    let mut total = 1usize;
    for &part in parts {
        if part.contains(&0) { return false; }
        let Some(next) = total.checked_add(part.len()) else { return false };
        total = next;
    }
    if total > out.len() { return false; }
    let mut at = 0;
    for &part in parts {
        out[at..at + part.len()].copy_from_slice(part);
        at += part.len();
    }
    out[at] = 0;
    out.starts_with(b"https://")
}

/// Format the static pointer manifest URL for `target` and `channel`.
pub fn format_pointer_url(out: &mut [u8; URL_BYTES], target: salamander_device::Target, channel: TestBuilds) -> bool {
    write_https_url(out, &[
        salamander_device::CATALOG_ORIGIN.as_bytes(),
        b"/updates/1/",
        target.identity().id.as_bytes(),
        b"/",
        channel.pointer_file(),
    ])
}

/// Format the immutable GitHub Releases download URL for a validated manifest version and target.
pub fn format_image_url(out: &mut [u8; URL_BYTES], version: &CStr, target: salamander_device::Target) -> bool {
    let bytes = version.to_bytes();
    if bytes.is_empty() || bytes.len() >= 24 || !semver2_valid(Some(version)) {
        return false;
    }
    write_https_url(out, &[
        salamander_device::RELEASE_SOURCE.as_bytes(),
        b"/download/v",
        bytes,
        b"/newt-",
        target.identity().id.as_bytes(),
        b".bin",
    ])
}
pub fn open_following<H: Http + ?Sized>(http: &mut H, clock: &mut dyn Clock, url: &mut [u8; URL_BYTES], location: &mut [u8; URL_BYTES], head: &mut HttpHead) -> bool {
    for hop in 0..=5 {
        if !url.starts_with(b"https://") { return false; }
        *head = HttpHead::default(); location[0] = 0;
        let Ok(address) = CStr::from_bytes_until_nul(url) else { return false };
        if !http.open(address, head, location, clock) { http.close(); return false; }
        if !matches!(head.status, 301 | 302 | 303 | 307 | 308) { return true; }
        http.close();
        if hop == 5 || head.location_cut || location[0] == 0 { return false; }
        url.copy_from_slice(location);
    }
    false
}
pub fn read_body(http: &mut dyn Http, clock: &mut dyn Clock, buffer: &mut [u8; READ_BYTES], cap: u32, take: &mut dyn FnMut(&[u8]) -> bool) -> BodyEnd {
    read_body_with_http(http, clock, buffer, cap, &mut |_, bytes| take(bytes))
}
/// The read's mutable HTTP loan ends before `take` receives it. A concrete
/// client can then lend its reclaimed frame without a separate permission.
pub fn read_body_with_http<H: Http + ?Sized>(http: &mut H, clock: &mut dyn Clock, buffer: &mut [u8; READ_BYTES], cap: u32, take: &mut dyn FnMut(&mut H, &[u8]) -> bool) -> BodyEnd {
    let mut total = 0;
    loop {
        let want = usize::try_from((cap - total).saturating_add(1)).unwrap_or(buffer.len()).min(buffer.len());
        let got = http.read(&mut buffer[..want], clock);
        if got < 0 { return BodyEnd::Broken; }
        if got == 0 { return BodyEnd::Whole; }
        if got as u32 > cap - total { return BodyEnd::TooLong; }
        let Some(bytes) = buffer.get(..got as usize) else { return BodyEnd::Broken };
        total += got as u32;
        if !take(http, bytes) { return BodyEnd::Refused; }
    }
}
