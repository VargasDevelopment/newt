// SPDX-License-Identifier: MIT
//! Bench-only A4 wake-to-read trace marks (`a4-wake-trace`, built only by
//! `tools/firmware-build-a4.py --wake-trace`). Without the feature,
//! `wake_mark!` and `wake_role!` expand to no tokens at all: even an empty
//! inline call changed register allocation in a shipping image. All marks
//! run on the UI task.

#[cfg(feature = "a4-wake-trace")]
// SAFETY: matching native entry (`a4_wake_trace.cpp::nb_a4_wake_mark`) takes
// two scalars, appends to a preallocated ring and retains nothing.
unsafe extern "C" {
    fn nb_a4_wake_mark(event: u16, arg: u16);
}

/// The Rust-owned range of `native/a4_wake_trace.h`'s IDs, which
/// tests/a4_wake_trace_test.py keeps in step.
#[derive(Clone, Copy)]
#[repr(u16)]
pub enum Event {
    /// 0 Home, 1 restored reader, 2 Books, 3 Quick Start.
    Destination = 0x40,
    /// A single `ReaderOpenRoute` flag, as its bit index.
    OpenRoute = 0x41,
    CacheMiss = 0x42,
    RoleBegin = 0x43,
    RoleEnd = 0x44,
    StatsClockBegin = 0x45,
    StatsClockEnd = 0x46,
    /// A physical button code, or 0x100 for a touch.
    ActionAccepted = 0x47,
    /// 1 the reader page, 0 its unavailable or error screen.
    Composed = 0x48,
    /// `resume_picture::Check` for the page just composed.
    PictureCheck = 0x49,
    /// The run loop's pass decided whether to paint (arg 1) or not (0). An
    /// unanswered action is dropped, so a later idle or battery repaint
    /// cannot pose as its response.
    ActionSettled = 0x4a,
}

/// What a bracketed paint shows, so the parser can tell `Opening` from the page.
#[derive(Clone, Copy)]
pub enum Role {
    Working(newt_reader_ui::SlowWork),
    Page,
    Picture,
}

#[cfg(feature = "a4-wake-trace")]
#[inline(always)]
pub fn mark(event: Event, arg: u16) {
    // SAFETY: scalar arguments only, on the UI task that owns the ring.
    unsafe { nb_a4_wake_mark(event as u16, arg) };
}

/// Marks a paint role until dropped.
#[cfg(feature = "a4-wake-trace")]
#[must_use]
pub struct RoleScope(());

#[cfg(feature = "a4-wake-trace")]
pub fn role(role: Role) -> RoleScope {
    mark(Event::RoleBegin, match role {
        Role::Working(work) => 1 | (work as u16) << 8,
        Role::Page => 2,
        Role::Picture => 3,
    });
    RoleScope(())
}

#[cfg(feature = "a4-wake-trace")]
impl Drop for RoleScope {
    fn drop(&mut self) { mark(Event::RoleEnd, 0) }
}

/// `wake_mark!(Destination, arg)` records one Rust-owned event.
#[cfg(feature = "a4-wake-trace")]
#[macro_export]
macro_rules! wake_mark {
    ($event:ident, $arg:expr) => { $crate::wake_trace::mark($crate::wake_trace::Event::$event, $arg) };
}
#[cfg(not(feature = "a4-wake-trace"))]
#[macro_export]
macro_rules! wake_mark {
    ($($unused:tt)*) => {};
}

/// `wake_role!(Page);` marks the rest of the enclosing block as one paint role.
#[cfg(feature = "a4-wake-trace")]
#[macro_export]
macro_rules! wake_role {
    ($($role:tt)+) => { let _role = $crate::wake_trace::role($crate::wake_trace::Role::$($role)+); };
}
#[cfg(not(feature = "a4-wake-trace"))]
#[macro_export]
macro_rules! wake_role {
    ($($unused:tt)*) => {};
}
