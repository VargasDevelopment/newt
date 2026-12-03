// SPDX-License-Identifier: MIT
//! ESP-IDF's asynchronous HTTP request is consumed by the card-owning UI task.
use core::{ffi::{CStr, c_char, c_void}, ptr::NonNull};

pub const QR_BYTES: usize = 1 + (33usize * 33).div_ceil(8);
pub const HOST: &[u8] = b"192.168.4.1";
pub const ORIGIN: &[u8] = b"http://192.168.4.1";
pub const TOKEN_BYTES: usize = 32;

#[repr(C)]
pub struct Join {
    pub ssid: [u8; 10],
    pub password: [u8; 11],
    pub qr: [u8; QR_BYTES],
}

pub struct Network(NonNull<c_void>);
pub struct Request(NonNull<c_void>);

unsafe extern "C" {
    fn newt_add_net_open(join: *mut Join) -> *mut c_void;
    fn newt_add_net_close(network: *mut c_void);
    fn newt_add_net_next(network: *mut c_void) -> *mut c_void;
    fn newt_add_net_uri(req: *mut c_void) -> *const c_char;
    fn newt_add_net_post(req: *mut c_void) -> bool;
    fn newt_add_net_size(req: *mut c_void) -> usize;
    fn newt_add_net_header(req: *mut c_void, name: *const c_char, out: *mut u8, length: usize) -> bool;
    fn newt_add_net_read(req: *mut c_void, out: *mut u8, length: usize) -> i32;
    fn newt_add_net_reply(req: *mut c_void, status: *const c_char, mime: *const c_char, body: *const u8, length: usize);
    fn newt_add_net_complete(req: *mut c_void);
    fn newt_wifi_random_word() -> u32;
}

pub fn random() -> u32 { unsafe { newt_wifi_random_word() } }

pub fn session_token() -> [u8; TOKEN_BYTES] {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut token = [0; TOKEN_BYTES];
    for group in token.chunks_exact_mut(8) {
        let mut draw = random();
        for digit in group {
            *digit = HEX[(draw & 15) as usize];
            draw >>= 4;
        }
    }
    token
}

impl Network {
    /// # Safety
    /// Called on the dedicated Wi-Fi boot, after the deferred SDK constructors.
    pub unsafe fn open() -> Option<(Self, Join)> {
        let mut join = Join { ssid: [0; 10], password: [0; 11], qr: [0; QR_BYTES] };
        let network = NonNull::new(unsafe { newt_add_net_open(&mut join) })?;
        Some((Self(network), join))
    }

    pub fn next(&self) -> Option<Request> {
        NonNull::new(unsafe { newt_add_net_next(self.0.as_ptr()) }).map(Request)
    }
}
impl Drop for Network {
    fn drop(&mut self) { unsafe { newt_add_net_close(self.0.as_ptr()) }; }
}
impl Drop for Request {
    fn drop(&mut self) { unsafe { newt_add_net_complete(self.0.as_ptr()) }; }
}

pub enum Received {
    Bytes(usize),
    Timeout,
    Disconnected,
}

impl Request {
    pub fn path(&self) -> &[u8] {
        unsafe { CStr::from_ptr(newt_add_net_uri(self.0.as_ptr())).to_bytes() }
    }
    pub fn post(&self) -> bool { unsafe { newt_add_net_post(self.0.as_ptr()) } }
    pub fn size(&self) -> usize { unsafe { newt_add_net_size(self.0.as_ptr()) } }

    pub fn header(&self, name: &CStr, buffer: &mut [u8]) -> bool {
        unsafe { newt_add_net_header(self.0.as_ptr(), name.as_ptr(), buffer.as_mut_ptr(), buffer.len()) }
    }

    pub fn matches(&self, name: &CStr, value: &[u8]) -> bool {
        let mut buffer = [0; 64];
        self.header(name, &mut buffer) && CStr::from_bytes_until_nul(&buffer).is_ok_and(|s| s.to_bytes() == value)
    }

    pub fn receive(&self, out: &mut [u8]) -> Received {
        match unsafe { newt_add_net_read(self.0.as_ptr(), out.as_mut_ptr(), out.len()) } {
            -2 => Received::Timeout,
            n if n > 0 => Received::Bytes(n as usize),
            _ => Received::Disconnected,
        }
    }

    pub fn reply(&self, status: &CStr, mime: &CStr, body: &[u8]) {
        unsafe { newt_add_net_reply(self.0.as_ptr(), status.as_ptr(), mime.as_ptr(), body.as_ptr(), body.len()) };
    }

    pub fn json(&self, body: &[u8]) {
        self.reply(c"200 OK", c"application/json", body);
    }
}
