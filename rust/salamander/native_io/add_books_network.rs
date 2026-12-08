// SPDX-License-Identifier: MIT
//! The card-owning UI task takes one HTTP request at a time.
use core::{ffi::{CStr, c_char, c_void}, marker::PhantomData, ptr::NonNull};

pub const QR_BYTES: usize = 1 + (33usize * 33).div_ceil(8);
#[repr(C)]
pub struct Join {
    pub ssid: [u8; 10],
    pub password: [u8; 11],
    pub qr: [u8; QR_BYTES],
}
impl Join {
    pub const EMPTY: Self = Self { ssid: [0; 10], password: [0; 11], qr: [0; QR_BYTES] };
}

/// The radio did not stop. Only a chip restart recovers it, through the
/// board so the panel powers off first.
pub struct Stuck;

/// Ends only through `close`, whose failure the caller must answer with a restart.
pub struct Network(NonNull<c_void>);
pub struct Request<'a>(NonNull<c_void>, PhantomData<&'a mut Network>);

// SAFETY: these declarations match the native server and host preview ABI,
// including the C layout of Join and the opaque handles.
unsafe extern "C" {
    fn newt_add_net_open(join: *mut Join, stuck: *mut bool) -> *mut c_void;
    #[cfg(feature = "dev-add-books-sta")]
    fn newt_add_net_open_sta(
        ssid: *const u8, ssid_len: usize, pass: *const u8, pass_len: usize,
        join: *mut Join, ip_out: *mut u8, ip_cap: usize, stuck: *mut bool,
    ) -> *mut c_void;
    fn newt_add_net_close(network: *mut c_void) -> bool;
    fn newt_add_net_next(network: *mut c_void) -> *mut c_void;
    fn newt_add_net_uri(req: *mut c_void) -> *const c_char;
    fn newt_add_net_post(req: *mut c_void) -> bool;
    fn newt_add_net_size(req: *mut c_void) -> usize;
    fn newt_add_net_header(req: *mut c_void, name: *const c_char, out: *mut u8, length: usize) -> bool;
    fn newt_add_net_read(req: *mut c_void, out: *mut u8, length: usize) -> i32;
    fn newt_add_net_reply(req: *mut c_void, status: *const c_char, mime: *const c_char, body: *const u8, length: usize, gzip: bool);
    fn newt_add_net_complete(req: *mut c_void);
    fn newt_wifi_random_word() -> u32;
}

pub fn random() -> u32 {
    // SAFETY: the platform RNG takes no pointers and requires no caller-owned state.
    unsafe { newt_wifi_random_word() }
}

impl Network {
    /// # Safety
    /// Called on the dedicated Wi-Fi boot, after the deferred SDK constructors.
    /// `Ok(None)` means the radio did not start and has stopped again.
    pub unsafe fn open(join: &mut Join) -> Result<Option<Self>, Stuck> {
        let mut stuck = false;
        // SAFETY: this boot owns the SDK; join and stuck are live, writable outputs.
        let network = unsafe { newt_add_net_open(join, &mut stuck) };
        opened(network, stuck)
    }

    /// # Safety
    /// Dev-only STA mode on the dedicated Wi-Fi boot; never compiled into release images.
    #[cfg(feature = "dev-add-books-sta")]
    pub unsafe fn open_sta(ssid: &[u8], pass: &[u8], join: &mut Join, ip_out: &mut [u8; 24]) -> Result<Option<Self>, Stuck> {
        let mut stuck = false;
        // SAFETY: all slices and output buffers are live for the synchronous native call.
        let network = unsafe {
            newt_add_net_open_sta(
                ssid.as_ptr(), ssid.len(), pass.as_ptr(), pass.len(),
                join, ip_out.as_mut_ptr(), ip_out.len(), &mut stuck,
            )
        };
        opened(network, stuck)
    }

    pub fn next(&mut self) -> Option<Request<'_>> {
        // SAFETY: this is the live server handle. The request borrows it exclusively.
        NonNull::new(unsafe { newt_add_net_next(self.0.as_ptr()) })
            .map(|request| Request(request, PhantomData))
    }

    pub fn close(self) -> Result<(), Stuck> {
        // SAFETY: the handle is owned here, with no outstanding request borrow.
        if unsafe { newt_add_net_close(self.0.as_ptr()) } { Ok(()) } else { Err(Stuck) }
    }
}
fn opened(network: *mut c_void, stuck: bool) -> Result<Option<Network>, Stuck> {
    if stuck { return Err(Stuck); }
    Ok(NonNull::new(network).map(Network))
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        // SAFETY: the server still owns this request and cannot advance it while borrowed.
        unsafe { newt_add_net_complete(self.0.as_ptr()) };
    }
}

pub enum Received {
    Bytes(usize),
    Timeout,
    Disconnected,
}

impl Request<'_> {
    pub fn path(&self) -> &[u8] {
        // SAFETY: the URI is NUL-terminated in the live request and stays valid
        // until the request is completed.
        unsafe { CStr::from_ptr(newt_add_net_uri(self.0.as_ptr())).to_bytes() }
    }
    pub fn post(&self) -> bool {
        // SAFETY: the server cannot replace this request while it is borrowed.
        unsafe { newt_add_net_post(self.0.as_ptr()) }
    }
    pub fn size(&self) -> usize {
        // SAFETY: the server cannot replace this request while it is borrowed.
        unsafe { newt_add_net_size(self.0.as_ptr()) }
    }

    pub fn header(&self, name: &CStr, buffer: &mut [u8]) -> bool {
        // SAFETY: the request is live, the name is NUL-terminated, and the output
        // is writable for the supplied length. The native call retains no pointers.
        unsafe { newt_add_net_header(self.0.as_ptr(), name.as_ptr(), buffer.as_mut_ptr(), buffer.len()) }
    }

    pub fn matches(&self, name: &CStr, value: &[u8]) -> bool {
        let mut buffer = [0; 64];
        self.header(name, &mut buffer) && CStr::from_bytes_until_nul(&buffer).is_ok_and(|s| s.to_bytes() == value)
    }

    pub fn receive(&self, out: &mut [u8]) -> Received {
        // SAFETY: the request is live and the native read is bounded by the output length.
        match unsafe { newt_add_net_read(self.0.as_ptr(), out.as_mut_ptr(), out.len()) } {
            -2 => Received::Timeout,
            n if n > 0 => Received::Bytes(n as usize),
            _ => Received::Disconnected,
        }
    }

    pub fn reply(&self, status: &CStr, mime: &CStr, body: &[u8]) {
        // SAFETY: the native reply reads both C strings and the sized body synchronously
        // while the request is live.
        unsafe { newt_add_net_reply(self.0.as_ptr(), status.as_ptr(), mime.as_ptr(), body.as_ptr(), body.len(), false) };
    }

    pub fn asset(&self, mime: &CStr, body: &[u8], gzip: bool) {
        // SAFETY: the request and sized body are live for the synchronous send, and
        // both header strings are NUL-terminated.
        unsafe { newt_add_net_reply(self.0.as_ptr(), c"200 OK".as_ptr(), mime.as_ptr(), body.as_ptr(), body.len(), gzip) };
    }

    pub fn json(&self, body: &[u8]) {
        self.reply(c"200 OK", c"application/json", body);
    }
}
