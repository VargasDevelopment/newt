//! The reader session's card latch (#199). A cancel closes the reader's
//! source. Until a reload under a [`Deadline`] reads it again, every native
//! card call returns [`Error::Closed`] and every route reports cancelled, so a
//! refused read is a cancel, never a changed book. Closing a descriptor stays
//! allowed, so nothing leaks while the latch is closed.
use crate::{Authority, Error, Result};
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

static CLOSED: AtomicBool = AtomicBool::new(false);
static GRANTED: AtomicBool = AtomicBool::new(false);

/// Whether card access is refused right now.
pub fn refused() -> bool {
    CLOSED.load(Relaxed) && !GRANTED.load(Relaxed)
}
/// The first step of every native card call.
pub fn check() -> Result<()> {
    if refused() { Err(Error::Closed) } else { Ok(()) }
}
/// Only the reader session sets this: closed exactly while a cancel holds its
/// source closed, and open again once the session ends.
pub fn set_closed(closed: bool) {
    CLOSED.store(closed, Relaxed);
}

/// The one reload's budget. Its deadline starts when it is built and can't
/// be removed, so no reload of a closed source runs unbounded.
pub struct Deadline<'a> {
    now: fn() -> u32,
    began: u32,
    limit: u32,
    stop: &'a dyn Fn() -> bool,
}
impl<'a> Deadline<'a> {
    pub fn start(now: fn() -> u32, limit: u32, stop: &'a dyn Fn() -> bool) -> Self {
        Self { now, began: now(), limit, stop }
    }
    /// Run `work`, the reload, with the latch open. When it ends the latch is
    /// what the session's source state says again.
    pub fn reload<R>(&self, work: impl FnOnce(&Self) -> R) -> R {
        GRANTED.store(true, Relaxed);
        let out = work(self);
        GRANTED.store(false, Relaxed);
        out
    }
}
impl Authority for Deadline<'_> {
    fn cancelled(&self) -> bool {
        (self.now)().wrapping_sub(self.began) >= self.limit || (self.stop)()
    }
}
