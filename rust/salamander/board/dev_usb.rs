// SPDX-License-Identifier: MIT
//! Thin SDK Serial/HWCDC boundary for console setup/writes and UsbChannel,
//! with no held buffer, task or protocol policy.

/// Arduino HWCDC's default TX ring buffer size (HWCDC::begin).
const HWCDC_TX_RING_BYTES: i32 = 256;

// SAFETY: matching native leaves use SDK Serial normally. The scoped RX
// leaves use the C3 HAL under an exclusive receive token; no pointer is retained.
unsafe extern "C" {
    fn nsc_begin();
    fn nsc_set_tx_timeout_ms(ms: u32);
    fn nsc_put_rx_begin() -> u32;
    fn nsc_put_rx_end(previous: u32);
    fn nsc_put_rx_read(out: *mut u8, max_len: usize, queue_empty: *mut u8) -> usize;
    fn nsc_connected() -> u8;
    fn nsc_link_present() -> u8;
    fn nb_micros() -> u32;
    fn nsc_available() -> i32;
    fn nsc_read_byte() -> i32;
    fn nsc_available_for_write() -> i32;
    fn nsc_wake_transmitter() -> u8;
    fn nsc_write(data: *const u8, len: usize) -> usize;
    fn nsc_flush();
}

/// Initialize the SDK Serial port (`Serial.begin(115200)`) and mint its sole
/// zero-sized receive authority.
///
/// # Safety
/// Call once, from firmware setup, before anything else uses the SDK Serial,
/// and link `serial_console.cpp` built with the firmware's USB flags.
pub unsafe fn begin() -> ReceiveOwner {
    // SAFETY: the caller's one-shot setup contract guarantees exclusive Serial
    // ownership; nsc_begin returns synchronously and retains no Rust pointer.
    unsafe {
        nsc_begin();
        ReceiveOwner::acquired()
    }
}

/// Set the SDK Serial global transmit timeout (`Serial.setTxTimeoutMs`).
///
/// # Safety
/// Call from firmware setup after `begin`, while the setup task owns the SDK
/// Serial exclusively. The SDK keeps one global value for every Serial user.
pub unsafe fn set_tx_timeout_ms(ms: u32) {
    // SAFETY: the caller holds exclusive setup-task ownership of the begun port.
    unsafe { nsc_set_tx_timeout_ms(ms) }
}

/// One direct synchronous SDK write (`Serial.write`), without checking
/// `connected()` or `available_for_write()` or waking the transmitter. Returns
/// the SDK's accepted count without retrying.
pub fn write_raw(bytes: &[u8]) -> usize {
    // SAFETY: `bytes` stays live for this synchronous existing SDK write.
    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }
}

fn wake_transmitter() -> bool {
    // SAFETY: nonblocking HAL transmit-tail wake; it neither waits nor
    // discards queued bytes, and reports whether the HW TX FIFO had room.
    unsafe { nsc_wake_transmitter() != 0 }
}

/// HWCDC's latched flag: false after unplug, but also after one slow write
/// while still plugged in. Writes use it; ending a session must not (#170).
pub fn connected() -> bool {
    // SAFETY: scalar SDK observation; false for the disconnected/unbegun port.
    unsafe { nsc_connected() != 0 }
}

/// The raw SOF monitor behind HWCDC's plug check, with no latch.
pub fn link_present() -> bool {
    // SAFETY: scalar SDK observation of the tick-hook monitor; no side effect.
    unsafe { nsc_link_present() != 0 }
}

pub fn available() -> i32 {
    // SAFETY: scalar SDK receive count; no byte is consumed or retained.
    unsafe { nsc_available() }
}

pub fn flush() {
    // SAFETY: the begun Serial owner calls this synchronously at shutdown.
    unsafe { nsc_flush() }
}

pub fn read_byte() -> i32 {
    // SAFETY: at most one synchronous SDK read after its availability query.
    // Native retains no pointer, and the SDK owns the initialized serial queue.
    unsafe { if nsc_available() > 0 { nsc_read_byte() } else { -1 } }
}

pub fn write(bytes: &[u8]) -> usize {
    if !connected() { return 0; }
    let _ = wake_transmitter();
    let space = available_for_write();
    if space <= 0 { return 0; }
    let count = bytes.len().min(space as usize);
    // SAFETY: the prefix lives through this one synchronous SDK write. Its
    // reported count is passed back unchanged; it is not a delivery promise.
    let written = unsafe { nsc_write(bytes.as_ptr(), count) };
    if written != 0 {
        let _ = wake_transmitter();
    }
    written
}

/// Flushes a trailing 64-byte USB full-packet boundary once HWCDC's TX ring
/// buffer is empty and the hardware EP1 IN FIFO has room to send a zero-length
/// packet. Returns true once accepted or disconnected.
pub fn flush_tx_tail() -> bool {
    if !connected() { return true; }
    if available_for_write() < HWCDC_TX_RING_BYTES {
        let _ = wake_transmitter();
        return false;
    }
    wake_transmitter()
}

/// Existing SDK transmit room, with no write or wake side effect.
pub fn available_for_write() -> i32 {
    // SAFETY: scalar SDK observation, retaining no object or buffer.
    unsafe { nsc_available_for_write() }
}

/// Waits until HWCDC's transmit ring has room for `bytes`, for at most
/// `budget_us`. Returns whether room came. Never writes, so HWCDC never
/// waits on its own and latches `connected` false (#170).
pub fn wait_for_room(bytes: usize, budget_us: u32) -> bool {
    let need = i32::try_from(bytes).unwrap_or(i32::MAX);
    // SAFETY: the SDK timer the board clock reads; startup began it before setup.
    let start = unsafe { nb_micros() };
    while available_for_write() < need {
        // SAFETY: as above.
        if unsafe { nb_micros() }.wrapping_sub(start) >= budget_us { return false; }
    }
    true
}

/// HWCDC's transmit ring size, the most one wait can make room for.
pub const TX_RING_BYTES: usize = HWCDC_TX_RING_BYTES as usize;

/// The sole begun Serial's receive authority. No memory or hardware state is
/// held; borrowing it prevents concurrent or nested receive loans.
pub struct ReceiveOwner(core::marker::PhantomData<*mut ()>);
impl ReceiveOwner {
    /// # Safety
    /// Mint once from the sole begun Serial owner on its UI task.
    pub unsafe fn acquired() -> Self { Self(core::marker::PhantomData) }
    pub fn receive(&mut self) -> PutReceive<'_> {
        // SAFETY: the mutable authority loan excludes another receiver until
        // Drop restores RX. Native atomically masks only its interrupt bit
        // before PutReceive starts with queue_empty = 0.
        let previous = unsafe { nsc_put_rx_begin() };
        PutReceive { previous, queue_empty: 0, _owner: core::marker::PhantomData }
    }
}
const _: () = assert!(core::mem::size_of::<ReceiveOwner>() == 0);

/// One exclusive UI-task receive loan; Drop restores only the prior RX bit.
/// TX remains on HWCDC throughout. No allocation or standing receive state.
///
/// Ordering proof for `queue_empty`: `ReceiveOwner::receive` masks
/// `USB_SERIAL_JTAG_INTR_SERIAL_OUT_RECV_PKT` before constructing `PutReceive`
/// with a fresh `queue_empty = 0`. Only HWCDC's masked RX ISR branch pushes
/// into the SDK `rx_queue`, and this `!Send`/`!Sync` guard keeps RX masked
/// until `Drop` restores the mask and destroys the guard (on completion,
/// takeover, timeout, or error). Once the first drain observes `rx_queue`
/// empty under that mask and sets `queue_empty = 1`, no byte can enter
/// `rx_queue` for the rest of this guard's life; cross-lease freshness comes
/// from fresh construction (`queue_empty: 0`) plus mask restoration on drop.
pub struct PutReceive<'owner> {
    previous: u32,
    queue_empty: u8,
    _owner: core::marker::PhantomData<&'owner mut ReceiveOwner>,
}
impl PutReceive<'_> {
    pub fn read_now(&mut self, out: &mut [u8]) -> usize {
        if out.is_empty() { return 0; }
        // SAFETY: this guard holds RX exclusion. Native retains no pointer.
        unsafe { nsc_put_rx_read(out.as_mut_ptr(), out.len(), &mut self.queue_empty) }
    }

    pub fn read(&mut self, out: &mut [u8], mut micros: impl FnMut() -> u32) -> usize {
        if out.is_empty() { return 0; }
        // Fast path: drain queued/FIFO bytes without touching the timer.
        // USB packets within a burst arrive between ticks; briefly poll an
        // empty FIFO before Core sleeps so control returns to Core's deadline.
        const QUIET_US: u32 = 250;
        let mut started: Option<u32> = None;
        loop {
            let got = self.read_now(out);
            if got > 0 { return got; }
            let now = micros();
            let start = *started.get_or_insert(now);
            if now.wrapping_sub(start) >= QUIET_US { return 0; }
        }
    }
    pub fn read_byte(&mut self, micros: impl FnMut() -> u32) -> i32 {
        let mut byte = [0u8; 1];
        if self.read(&mut byte, micros) == 1 { i32::from(byte[0]) } else { -1 }
    }
}
impl Drop for PutReceive<'_> {
    fn drop(&mut self) {
        // Defensive clear before restoring the RX mask; cross-lease freshness
        // comes from ReceiveOwner::receive constructing a fresh queue_empty = 0
        // plus mask restoration here.
        self.queue_empty = 0;
        // SAFETY: the guard still holds its exclusive loan. Restore only the
        // saved RX enable bit; leave pending bytes/raw status and TX untouched.
        unsafe { nsc_put_rx_end(self.previous) }
    }
}
