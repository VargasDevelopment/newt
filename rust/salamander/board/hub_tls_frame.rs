// SPDX-License-Identifier: MIT
//! Frozen update_mode_runtime.h's single in-frame TLS heap and allocator pair.
use core::{ffi::c_void, ptr};
use newt_core::frame::{Frame, FRAME_BYTES};
use super::tls_frame_native as native;

const HEADER_ALIGNMENT: usize = 16;

/// No acquisition: callbacks run only inside Https's exclusive BSS-frame epoch,
/// and use the provenance `lend_with` exposed from that exclusive borrow.
fn frame() -> *mut u8 { ptr::with_exposed_provenance_mut(crate::app_frame::logical_addr()) }

/// Live spills the table can hold. RSA peaks at 4 on Virtual X3.
const SPILL_SLOTS: usize = 16;

/// One live general-heap block the owner spilled, and the charge it holds.
/// A null block marks a vacant slot, whose charge is 0.
#[derive(Clone, Copy)]
struct Spill {
    block: *mut c_void,
    charge: usize,
}
const VACANT: Spill = Spill { block: ptr::null_mut(), charge: 0 };

/// Rust's own bookkeeping, stored between the SDK header and the arena.
/// Live spill is the table's sum, not a separate counter, so a refund cannot
/// underflow and a freed block cannot be refunded twice.
#[repr(C, align(16))]
struct Books {
    spills: [Spill; SPILL_SLOTS],
}
impl Books {
    const EMPTY: Self = Self { spills: [VACANT; SPILL_SLOTS] };

    fn live(&self) -> usize { self.spills.iter().map(|spill| spill.charge).sum() }

    /// A vacant slot, if `charge` more live spill stays within the cap.
    fn vacancy(&mut self, charge: usize) -> Option<&mut Spill> {
        if self.live().checked_add(charge)? > HUB_SPILL_CAP { return None; }
        self.spills.iter_mut().find(|spill| spill.block.is_null())
    }

    /// Vacates `block`'s slot. Blocks the table never held change nothing.
    fn refund(&mut self, block: *mut c_void) {
        if block.is_null() { return; }
        if let Some(spill) = self.spills.iter_mut().find(|spill| spill.block == block) {
            *spill = VACANT;
        }
    }
}

/// The frame's only layout: [align pad][SDK header][Books][arena .. frame end].
/// The arena starts where Books ends, so the SDK allocator never owns them.
struct Loan {
    header: *mut c_void,
    books: *mut Books,
    arena: *mut u8,
    arena_bytes: usize,
}

fn loan(frame: *mut u8) -> Loan {
    let header = header(frame);
    // SAFETY: the frozen 52,272-byte frame holds the header and Books; native
    // asserts the header's size is a multiple of 16, so Books stay aligned.
    unsafe {
        let books = header.cast::<u8>().add(native::nh_tls_header_bytes()).cast::<Books>();
        let arena = books.add(1).cast::<u8>();
        Loan { header, books, arena, arena_bytes: FRAME_BYTES - arena.offset_from(frame) as usize }
    }
}
/// The layout's first field alone, for callbacks that never touch Books.
fn header(frame: *mut u8) -> *mut c_void {
    // SAFETY: the frozen 52,272-byte frame has room for its first aligned header.
    unsafe { frame.add(frame.align_offset(HEADER_ALIGNMENT)).cast() }
}

pub fn matches(frame: *mut Frame) -> bool { frame.addr() == crate::app_frame::logical_addr() }

/// # Safety
/// The caller exclusively holds the fixed logical frame. On success the caller
/// must reclaim the loan, or restart without touching the frame again.
pub unsafe fn lend(frame: *mut Frame) -> bool {
    lend_with(frame, calloc, free)
}

/// Live charge the owner may hold in the general heap: about 2.2x the
/// 5,578 B live RSA charge and 1.8x the 6,807 B extra-certificate charge
/// measured on Virtual X3. Cumulative churn is free.
const HUB_SPILL_CAP: usize = 12_288;

// Conservative fixed overhead for canaries, alignment, the TLSF header and
// a remainder too small to split. Size-class rounding is charged separately.
const HUB_OVERFLOW_BLOCK_OVERHEAD: usize = 64;

/// # Safety
/// The caller exclusively holds the fixed logical frame. On success the caller
/// must reclaim the loan, or restart without touching the frame again.
pub unsafe fn lend_hub(frame: *mut Frame) -> bool {
    lend_with(frame, hub_calloc, hub_free)
}

fn lend_with(frame: *mut Frame, allocate: native::Calloc, release: native::Free) -> bool {
    if !matches(frame) { return false; }
    let frame = frame.cast::<u8>();
    // Callbacks recover the frame from this exclusive borrow, not a fresh
    // pointer to the BSS owner.
    let _ = frame.expose_provenance();
    // SAFETY: the exclusive loan owns Books, outside the header and the arena.
    // They are written before arena setup, which must leave them intact, and
    // every Hub build lend starts empty so reclaim can read them.
    unsafe { loan(frame).books.write(Books::EMPTY); }
    // SAFETY: the exclusive frame epoch has no UI/native references. Native
    // constructs exactly the frozen opaque heap/owner/lock in this frame.
    unsafe {
        native::nh_tls_construct(header(frame));
        let loan = loan(frame);
        if !native::nh_tls_register(loan.header, loan.arena, loan.arena_bytes) { return false; }
        native::nh_tls_bind_task_lock(loan.header);
        let _ = native::nh_tls_install(allocate, release);
    }
    true
}

/// # Safety
/// This is the caller's live frame loan and all of its sessions have closed.
pub unsafe fn reclaim(frame: *mut Frame, lowest: &mut usize) -> bool {
    let mut allocated = 0;
    let mut minimum = 0;
    // SAFETY: a successful lend initialized this same header/heap, whose lock
    // synchronizes SDK frees. No frame reference exists while the heap is live.
    unsafe { native::nh_tls_info(header(frame.cast()), &mut allocated, &mut minimum); }
    *lowest = (*lowest).min(minimum);
    if allocated != 0 { return false; }
    // A live spill keeps the loan like a live arena block, so its later free
    // still refunds, and the pass ends Kept instead of losing the charge.
    // SAFETY: lend_with initialized Books; reclaim runs on the lending task.
    if unsafe { (*loan(frame.cast()).books).live() } != 0 { return false; }
    // SAFETY: all frame blocks are gone. Restore the original SDK allocator
    // before wiping its entire backing; callbacks cannot access it afterward.
    unsafe {
        let _ = native::nh_tls_restore();
        ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_BYTES);
    }
    true
}

// SAFETY: installed only under the exclusive frame epoch. SDK callers use C
// calloc extents; other tasks/overflow/zero inputs use the original allocator.
// Keep the linked allocator proof on straight-line returns even at -Oz.
#[unsafe(link_section = ".text.newt_tls_calloc")]
unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    let loan = header(frame());
    // SAFETY: callback installation follows header initialization; the native
    // task comparison reads only its actual stored SDK task handle.
    if unsafe { native::nh_tls_owner_is_current(loan) } && count != 0 && size != 0 {
        if let Some(bytes) = count.checked_mul(size) {
            // SAFETY: this task owns the initialized loan and the size is checked.
            let result = unsafe { arena_calloc(loan, bytes) };
            if !result.is_null() { return result; }
        }
    }
    // SAFETY: preserve the SDK's own zero/overflow/failure behavior on fallback.
    unsafe { native::nh_tls_default_calloc(count, size) }
}

// SAFETY: callers pass the live frame heap on its owning task and a checked size.
#[inline]
#[unsafe(link_section = ".text.newt_tls_arena_calloc")]
unsafe fn arena_calloc(loan: *mut c_void, bytes: usize) -> *mut c_void {
    // A larger extent could wrap multi_heap's alignment rounding into a small
    // block that the zeroing below would overrun.
    if bytes > FRAME_BYTES { return ptr::null_mut(); }
    // SAFETY: the initialized locked heap receives this checked extent.
    let result = unsafe { native::nh_tls_malloc(loan, bytes) };
    if !result.is_null() {
        // SAFETY: successful allocation uniquely owns the requested bytes.
        unsafe { ptr::write_bytes(result.cast::<u8>(), 0, bytes); }
    }
    result
}

fn spill_charge(bytes: usize) -> Option<usize> {
    // Even an 8-class TLSF heap rounds by less than an eighth. Larger heaps
    // use finer classes. The fixed overhead also covers rounding the canaries.
    bytes.checked_add(bytes / 8)?.checked_add(HUB_OVERFLOW_BLOCK_OVERHEAD)
}

// SAFETY: only installed by lend_hub. Only the owner spills or edits Books.
// Spilled blocks keep the SDK default free path.
#[unsafe(link_section = ".text.newt_tls_hub_calloc")]
unsafe extern "C" fn hub_calloc(count: usize, size: usize) -> *mut c_void {
    let Loan { header, books, .. } = loan(frame());
    // SAFETY: the installed callback has a live header. Other tasks keep the
    // original allocator and never access Books.
    if !unsafe { native::nh_tls_owner_is_current(header) } {
        // SAFETY: preserve the SDK default allocator ABI on this task.
        return unsafe { native::nh_tls_default_calloc(count, size) };
    }
    let Some(bytes) = count.checked_mul(size).filter(|&n| n != 0) else { return ptr::null_mut(); };
    // SAFETY: this task owns the initialized arena and the size is checked.
    let block = unsafe { arena_calloc(header, bytes) };
    if !block.is_null() { return block; }
    let Some(charge) = spill_charge(bytes) else { return ptr::null_mut(); };
    // SAFETY: only the owning task reads or edits the initialized Books.
    let Some(spill) = (unsafe { &mut *books }).vacancy(charge) else { return ptr::null_mut(); };
    // SAFETY: the SDK default allocator keeps its own zero/failure behavior.
    let block = unsafe { native::nh_tls_default_calloc(count, size) };
    if !block.is_null() { *spill = Spill { block, charge }; }
    block
}

// SAFETY: only installed by lend_hub, beside hub_calloc.
#[unsafe(link_section = ".text.newt_tls_hub_free")]
unsafe extern "C" fn hub_free(block: *mut c_void) {
    let first = frame();
    let Loan { header, books, .. } = loan(first);
    // The address range decides: arena blocks never reach the table. Only the
    // owner edits it. Sessions free on the lending task; if another task ever
    // frees an owner's spill, it stays charged and reclaim keeps the loan
    // (controlled restart) rather than under-counting.
    // SAFETY: the installed callback has a live header and initialized Books.
    if !in_arena(first, block) && unsafe { native::nh_tls_owner_is_current(header) } {
        // SAFETY: only the owner edits the initialized spill table.
        unsafe { (*books).refund(block) };
    }
    // SAFETY: free routes the pointer to the allocator that produced it.
    unsafe { free(block) }
}

// SAFETY: mbedTLS returns its original pointer once to this installed pair;
// address membership chooses the same allocator without a second owner table.
#[unsafe(link_section = ".text.newt_tls_free")]
unsafe extern "C" fn free(bytes: *mut c_void) {
    let first = frame();
    if in_arena(first, bytes) {
        // SAFETY: membership identifies the original locked frame heap block.
        unsafe { native::nh_tls_free(header(first), bytes); }
    } else {
        // SAFETY: every other pointer, including null, goes to SDK default free.
        unsafe { native::nh_tls_default_free(bytes); }
    }
}

/// Frame membership. Only the frame heap hands out pointers inside the frame.
fn in_arena(first: *mut u8, block: *mut c_void) -> bool {
    let address = block as usize;
    address >= first as usize && address - (first as usize) < FRAME_BYTES
}
