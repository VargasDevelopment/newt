// SPDX-License-Identifier: MIT
//! Private Hub images only: the Hub's one TLS connection, and the handshake
//! callback that asks Rust for the endpoint trust decision. No Hub types
//! cross here; the caller decides from what the handshake established.
use core::{cell::RefCell, ffi::{c_int, c_void}, ptr::{from_ref, NonNull}};
pub use newt_core::{hub_chain::Seen, hub_time::Validity};
use newt_core::{hub_chain::{Chain, FATAL}, hub_http::Step};

/// One handshake's decision. Shared, with interior state: the SDK's callback
/// and the owner hold the same pointer, so neither borrow excludes the other.
pub struct Hook<'a> {
    decide: &'a dyn Fn(Seen<'_>, Option<Validity>) -> bool,
    chain: RefCell<Chain>,
    official: bool,
    #[cfg(feature = "hub-trace")]
    marks: [core::cell::Cell<u32>; 5],
}

/// The loop task's stack low at each phase of the pass. A low only falls,
/// so a phase whose mark equals the one before went no deeper.
#[derive(Clone, Copy)]
pub enum Phase { Base, Trust, Open, Write, Read }

impl<'a> Hook<'a> {
    pub fn new(official: bool, decide: &'a dyn Fn(Seen<'_>, Option<Validity>) -> bool) -> Self {
        Self {
            decide,
            official,
            chain: RefCell::default(),
            #[cfg(feature = "hub-trace")]
            marks: Default::default(),
        }
    }

    #[cfg(not(feature = "hub-trace"))]
    #[inline(always)]
    pub fn mark(&self, _: Phase) {}

    #[cfg(feature = "hub-trace")]
    pub fn mark(&self, phase: Phase) {
        self.marks[phase as usize].set(stack_low());
    }

    /// Each phase's stack low in bytes; 0: not reached.
    #[cfg(feature = "hub-trace")]
    pub fn marks(&self) -> [u32; 5] { self.marks.each_ref().map(|mark| mark.get()) }

    /// The callback ran, and the last leaf it was asked about was accepted.
    pub fn accepted(&self) -> bool {
        self.chain.borrow().accepted()
    }
}

// SAFETY: update_https.cpp's hubBundle, called with its live HubSession
// context and mbedTLS's original certificate, depth and flags.
type Bundle = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32) -> c_int;

// SAFETY: update_https.cpp's Hub leaves over esp_tls. The hook pointer is
// read by the TLS verify callback until nhub_close clears the session.
unsafe extern "C" {
    fn nhub_open(host: *const u8, length: usize, port: u16, hook: *const c_void) -> *mut c_void;
    fn nhub_leaf_dates(certificate: *const c_void, dates: *mut [[c_int; 6]; 2]);
    fn nhub_connect(connection: *mut c_void, left: c_int) -> c_int;
    fn nhub_write(connection: *mut c_void, bytes: *const u8, count: usize) -> c_int;
    fn nhub_read(connection: *mut c_void, bytes: *mut u8, count: usize) -> c_int;
    fn nhub_quiet(connection: *mut c_void) -> bool;
    fn nhub_wait(connection: *mut c_void, write: bool, milliseconds: u32);
    fn nhub_close(connection: *mut c_void);
    #[cfg(feature = "hub-trace")]
    fn nb_hw_current_task_stack_low(out: *mut u32) -> i32;
}

/// The calling task's stack low since boot, in bytes; 0 if unavailable.
/// Diagnostic builds only.
#[cfg(feature = "hub-trace")]
pub fn stack_low() -> u32 {
    let mut low = 0;
    // SAFETY: a synchronous read-only probe of the calling task, into private output.
    if unsafe { nb_hw_current_task_stack_low(&mut low) } == 0 { low } else { 0 }
}

/// One connection and its TLS session. Its operations do not block, except
/// `connect`, for its TCP wait and handshake arithmetic, and `wait`.
pub struct Connection<'a> {
    raw: NonNull<c_void>,
    /// The verify callback reads it until the drop.
    _hook: &'a Hook<'a>,
}

impl<'a> Connection<'a> {
    /// Begin the name lookup. None: no memory, or a session is live already,
    /// which stays as it was.
    ///
    /// # Safety
    /// The connection is dropped on this task before the hook expires. On X3
    /// this task must also keep the TLS frame lent until that drop.
    pub unsafe fn open(host: &str, port: u16, hook: &'a Hook<'a>) -> Option<Self> {
        // SAFETY: open copies the host; the borrow keeps `hook` live until the drop.
        let raw = unsafe { nhub_open(host.as_ptr(), host.len(), port, from_ref(hook).cast()) };
        NonNull::new(raw).map(|raw| Self { raw, _hook: hook })
    }

    /// The lookup, TCP and the handshake, one step at a time within `left` ms.
    pub fn connect(&mut self, left: u32) -> Step {
        let left = c_int::try_from(left).unwrap_or(c_int::MAX);
        // SAFETY: the live connection and, until its drop, its hook.
        step(unsafe { nhub_connect(self.raw.as_ptr(), left) })
    }

    pub fn write(&mut self, bytes: &[u8]) -> Step {
        // SAFETY: the live connection and one readable extent.
        step(unsafe { nhub_write(self.raw.as_ptr(), bytes.as_ptr(), bytes.len()) })
    }

    /// Done(0): the peer closed.
    pub fn read(&mut self, bytes: &mut [u8]) -> Step {
        // SAFETY: the live connection and one writable extent.
        step(unsafe { nhub_read(self.raw.as_ptr(), bytes.as_mut_ptr(), bytes.len()) })
    }

    pub fn quiet(&mut self) -> bool {
        // SAFETY: the live connection; peeks at its socket.
        unsafe { nhub_quiet(self.raw.as_ptr()) }
    }

    pub fn wait(&mut self, step: Step, milliseconds: u32) {
        // SAFETY: the live connection; waits on its socket.
        unsafe { nhub_wait(self.raw.as_ptr(), step == Step::WantWrite, milliseconds) }
    }
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        // SAFETY: the unique live connection, with the frame still lent (`open`).
        unsafe { nhub_close(self.raw.as_ptr()) }
    }
}

fn step(result: c_int) -> Step {
    match result {
        -1 => Step::WantRead,
        -2 => Step::WantWrite,
        -4 => Step::Unverified,
        _ => usize::try_from(result).map_or(Step::Failed, Step::Done),
    }
}

/// The TLS frame loan, for the Hub session its header holds: the header
/// hub_tls_frame.rs constructs, at the frame's first 16-aligned byte. Never
/// null; a loan only while the frame is lent, else pixels.
// SAFETY: update_https.cpp's only caller, hubSlot, runs while the frame is lent.
#[cfg(not(feature = "a4"))]
#[unsafe(no_mangle)]
extern "C" fn newt_hub_loan() -> *mut c_void {
    // The provenance tls_frame::lend_with exposed from the live loan.
    let frame: *mut u8 = core::ptr::with_exposed_provenance_mut(crate::app_frame::logical_addr());
    // SAFETY: the fixed frame's own address; its header fits in the frame.
    unsafe { frame.add(frame.align_offset(16)).cast() }
}

/// The profile is fixed for the lifetime of the hook that verifies this link.
// SAFETY: nhub_open passes the live Hook it received from Connection::open.
#[unsafe(no_mangle)]
unsafe extern "C" fn newt_hub_uses_ca(hook: *const c_void) -> bool {
    // SAFETY: the native callback passes the live Hook from this connection.
    unsafe { (*hook.cast::<Hook<'_>>()).official }
}

// SAFETY: called by update_https.cpp's TLS verify callback with the live
// hook from `open`, the Hub's bundle wrapper and its live HubSession context,
// and mbedTLS's arguments for one certificate.
#[unsafe(no_mangle)]
unsafe extern "C" fn newt_hub_certificate(hook: *const c_void, bundle: Bundle, context: *mut c_void,
    certificate: *mut c_void, depth: c_int, flags: *mut u32, spki: *const u8, bytes: usize,
) -> c_int {
    // SAFETY: the live hook (see `Connection`), and mbedTLS's flags for this call.
    let (hook, flags) = unsafe { (&*hook.cast::<Hook<'_>>(), &mut *flags) };
    let spki = if spki.is_null() { &[][..] } else {
        // SAFETY: mbedTLS lends the parsed certificate's buffer for this call.
        unsafe { core::slice::from_raw_parts(spki, bytes) }
    };
    let Ok(mut chain) = hook.chain.try_borrow_mut() else { return FATAL };
    chain.certificate(depth, flags, spki,
        // SAFETY: pass the wrapper its original context and SDK arguments.
        |flags| unsafe { bundle(context, certificate, depth, flags) },
        |seen| {
            let dates = if hook.official { leaf_validity(certificate) } else { None };
            let accepted = (hook.decide)(seen, dates);
            hook.mark(Phase::Trust);
            accepted
        })
}

#[inline(never)]
fn leaf_validity(certificate: *const c_void) -> Option<Validity> {
    let mut dates = [[0; 6]; 2];
    // SAFETY: the current verify callback lends the SDK's parsed certificate.
    unsafe { nhub_leaf_dates(certificate, &mut dates); }
    let [from, to] = dates;
    Some(Validity {
        not_before: newt_core::hub_time::timestamp(from)?,
        not_after: newt_core::hub_time::timestamp(to)?,
    })
}
