// SPDX-License-Identifier: MIT
//! Frozen HTTPS client and update-mode logical-frame TLS loan, one UI scope.
use core::{ffi::CStr, marker::PhantomData, ptr::NonNull};
use newt_c3_board::update_https::{HttpClient, SweepTimer};
#[cfg(all(not(feature = "a4"), not(feature = "hub")))]
use newt_c3_board::update_https::tls_frame;
#[cfg(all(not(feature = "a4"), feature = "hub"))]
use newt_c3_board::tls_frame;
#[cfg(feature = "hub")]
#[path = "update_https_hub.rs"]
pub mod hub;
use newt_core::{frame::Frame, network_clock::NetworkTime, update_online::{Clock, Http, HttpHead, URL_BYTES}};

/// The existing exclusive frame loan plus the sole update-boot `Sdk` lease;
/// no client, timer or heap until Http use. Keep this scope outside Wi-Fi
/// join/cleanup, so a kept frame takes the real nonreturning update restart
/// path before this owner's final safety boundary.
#[inline(always)]
pub fn with_https<R>(
    logical: &mut Frame,
    sdk: &mut crate::update_native::Sdk,
    work: impl for<'frame> FnOnce(&mut Https<'frame>, &mut crate::update_native::Sdk) -> R,
) -> R {
    let mut http = Https::new(logical);
    let result = work(&mut http, sdk);
    drop(http);
    result
}

/// One Hub network duty's trust floor and opportunistic network-clock sink.
/// Every Hub HTTPS pass borrows this single handle so no CA-verified path can
/// omit clock capture, while `Floor` stays independent of HTTP `Date:`.
#[cfg(feature = "hub")]
pub struct HubDuty<'a> {
    floor: Option<&'a newt_core::hub_time::Floor>,
    clock: core::cell::Cell<NetworkTime>,
}

#[cfg(feature = "hub")]
impl<'a> HubDuty<'a> {
    pub fn new(floor: Option<&'a newt_core::hub_time::Floor>) -> Self {
        Self { floor, clock: core::cell::Cell::new(NetworkTime { seconds: 0, at_ms: 0 }) }
    }
    pub fn network_time(&self) -> NetworkTime { self.clock.get() }
}

/// A Hub pass's frame loan. Unlike `with_https`, it takes no `Sdk` witness:
/// Hub Sync opens it before its own `sdk.with_join`, which `work` then needs,
/// and the other Hub passes open it inside a join, whose `JoinScope` already
/// holds that borrow. Only Hub network sessions (separate boot or A4 visit) call it.
#[cfg(feature = "hub")]
pub fn with_hub_https<R>(logical: &mut Frame, duty: &HubDuty<'_>,
    work: impl FnOnce(&mut Https<'_>) -> R,
) -> R {
    let mut http = Https::new(logical);
    http.hub_floor = duty.floor;
    http.hub_clock = Some(&duty.clock);
    work(&mut http)
}

pub struct Https<'frame> {
    #[cfg(feature = "hub")]
    hub_floor: Option<&'frame newt_core::hub_time::Floor>,
    #[cfg(feature = "hub")]
    hub_clock: Option<&'frame core::cell::Cell<NetworkTime>>,
    frame: NonNull<Frame>,
    client: Option<HttpClient>,
    timer: Option<SweepTimer>,
    deadline: u32,
    lent: bool,
    kept: bool,
    sessions: u32,
    lowest: usize,
    time: NetworkTime,
    answered: bool,
    #[cfg(feature = "hub-trace")]
    lows: [u32; 5],
    #[cfg(feature = "hub-demo")]
    hub_tls_done_ms: Option<u32>,
    _exclusive: PhantomData<&'frame mut Frame>,
    _ui_task: PhantomData<*mut ()>,
}
impl<'frame> Https<'frame> {
    fn new(logical: &'frame mut Frame) -> Self {
        Self {
            #[cfg(feature = "hub")]
            hub_floor: None,
            #[cfg(feature = "hub")]
            hub_clock: None,
            frame: NonNull::from(logical), client: None, timer: None, deadline: 0,
            lent: false, kept: false, sessions: 0, lowest: usize::MAX,
            time: NetworkTime { seconds: 0, at_ms: 0 }, answered: false,
            #[cfg(feature = "hub-trace")]
            lows: [0; 5],
            #[cfg(feature = "hub-demo")]
            hub_tls_done_ms: None,
            _exclusive: PhantomData, _ui_task: PhantomData }
    }
    pub fn kept(&self) -> bool { self.kept }
    pub fn sessions(&self) -> u32 { self.sessions }
    pub fn frame_lowest(&self) -> usize { self.lowest }
    pub fn time(&self) -> NetworkTime { self.time }

    /// Frozen local UpdateHttps destruction boundary, before Wi-Fi teardown.
    /// The outer scope retains only frame permission and the result metadata.
    pub fn end_sessions(&mut self) { self.close(); self.stop_sweep(); }

    pub fn with_frame<R>(&mut self, work: impl for<'loan> FnOnce(Option<&'loan mut Frame>) -> R) -> R {
        if self.lent || self.kept { return work(None); }
        // SAFETY: this owner retains the exclusive original frame epoch. No
        // TLS block/hook is live, and this short loan cannot escape the closure.
        work(Some(unsafe { &mut *self.frame.as_ptr() }))
    }
    fn remaining(&self, clock: &mut dyn Clock) -> u32 {
        let left = self.deadline.wrapping_sub(clock.millis()) as i32;
        if self.timer.is_some() && left > 0 { left as u32 } else { 0 }
    }
    fn close_client(&mut self) {
        let Some(client) = self.client.take() else { return; };
        // SAFETY: sole update-boot SDK lease; all header contexts have detached.
        unsafe { client.close() };
    }
    fn reclaim_frame(&mut self) {
        if !self.lent { return; }
        #[cfg(not(feature = "a4"))]
        {
            // SAFETY: prior tls_frame::lend succeeded on self.frame and close_client
            // closed the UI task's sole HTTPS client. On single-core ESP32-C3,
            // loopTask (prio 1) cannot preempt higher-priority Wi-Fi EAPOL callers
            // inside non-blocking nh_tls_owner_is_current, and no other <=prio-1
            // task calls mbedTLS, so nh_tls_restore precedes the wipe without racing.
            self.kept = !unsafe { tls_frame::reclaim(self.frame.as_ptr(), &mut self.lowest) };
            self.lent = self.kept;
        }
    }
    fn stop_sweep(&mut self) {
        let Some(timer) = self.timer.take() else { return; };
        // SAFETY: sole update-boot SDK lease on this live sweep timer.
        unsafe { timer.stop() };
    }
}
impl Http for Https<'_> {
    fn limit(&mut self, milliseconds: u32, clock: &mut dyn Clock) {
        self.stop_sweep();
        self.deadline = clock.millis().wrapping_add(milliseconds);
        // SAFETY: sole update-boot SDK lease; Salamander's sweep timer receives
        // only the u32 deadline by value, never a pointer into Https.
        self.timer = unsafe { SweepTimer::create(self.deadline) };
        if let Some(timer) = self.timer.as_mut() {
            // SAFETY: create returned this live, uniquely owned SDK timer.
            if !unsafe { timer.start_periodic(1_000_000) } { self.stop_sweep(); }
        }
    }
    fn open(&mut self, url: &CStr, head: &mut HttpHead, location: &mut [u8; URL_BYTES], clock: &mut dyn Clock) -> bool {
        if self.kept { return false; }
        #[cfg(not(feature = "a4"))]
        if !self.lent {
            if !tls_frame::matches(self.frame.as_ptr()) { crate::app_power::stop(); }
            // SAFETY: sole update-boot SDK lease and exclusive BSS logical-frame
            // epoch verified above; close/Drop reclaims or halts before return.
            self.lent = unsafe { tls_frame::lend(self.frame.as_ptr()) };
            self.sessions = self.sessions.wrapping_add(u32::from(self.lent));
        }
        // Frozen base open closes only its client, retaining this TLS epoch.
        self.close_client();
        let left = self.remaining(clock);
        if left == 0 { return false; }
        // SAFETY: synchronous init copies URL into its SDK owner; config always
        // attaches the exact certificate bundle and disables native redirects.
        self.client = unsafe { HttpClient::init(url, left.min(10_000)) };
        let Some(client) = self.client.as_mut() else { return false; };
        // SAFETY: one GET open on the valid, configured client, no body to write.
        if !unsafe { client.open() } { return false; }
        // SAFETY: synchronous header fetch attaches and detaches its stack
        // context on this live client, halting via app_power::stop if detach fails.
        let Some((length, cut)) = (unsafe {
            client.fetch_headers(head, location, crate::app_power::stop)
        }) else { return false; };
        // SAFETY: fetch ended and detached its stack callback, client stays live.
        head.status = unsafe { client.status() };
        head.length = if length > 0 { length } else { -1 };
        let opened = head.status > 0 && !cut;
        if opened && !self.answered {
            self.answered = true;
            self.time = NetworkTime { seconds: head.date, at_ms: clock.millis() };
        }
        opened
    }
    fn read(&mut self, bytes: &mut [u8], clock: &mut dyn Clock) -> i32 {
        let Some(client) = self.client.as_mut() else { return -1; };
        let left = self.deadline.wrapping_sub(clock.millis()) as i32;
        if self.timer.is_none() || left <= 0 { return -1; }
        // SAFETY: the short writable extent belongs to this one blocking read;
        // Core's read buffer fits the frozen SDK int-count ABI, no loan retained.
        let got = unsafe { client.read(bytes) };
        if got != 0 { return if got > 0 { got } else { -1 }; }
        // SAFETY: only actual SDK-complete reception establishes successful EOF.
        if unsafe { client.complete() } { 0 } else { -1 }
    }
    fn close(&mut self) {
        self.close_client();
        self.reclaim_frame();
    }
}
impl Drop for Https<'_> {
    fn drop(&mut self) {
        self.end_sessions();
        // The caller's real restart normally handles kept before returning.
        // Never return the exclusive frame while any SDK allocation retains it.
        if self.kept { crate::app_power::stop(); }
    }
}
