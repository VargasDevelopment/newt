// SPDX-License-Identifier: MIT
//! A Hub pass on the update boot's one HTTPS owner: one TLS connection for
//! every request, within the owner's one deadline. It shares the
//! logical-frame TLS loan, deadline sweep and teardown with Check. The
//! endpoint trust decision runs inside the handshake, so a refused endpoint
//! never receives a request byte, and the pass returns the frame before the
//! caller can draw.
use core::cell::Cell;
use newt_c3_board::hub_https::{Connection, Hook, Phase, Seen};
use newt_core::{hub_time::{Floor, OFFICIAL_ORIGIN, Validity}, hub_http::{Failure, Pass, Step, Wire}, network_clock::NetworkTime, update_online::{Clock, Http}};
use newt_hub_protocol::device::{credentials::{Origin, Trust}, trust::{self, Dates, Handshake, Refusal}};
use super::Https;
#[cfg(not(feature = "a4"))]
use super::tls_frame;

/// The wait between a request's TLS records. It yields to Wi-Fi and lwIP so
/// they can send the last record and free its transmit copies first: written
/// back to back, a large request's copies build up and split the heap's
/// largest block below its floor.
const PACE_MS: u32 = 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HubFailure {
    /// An earlier session kept the frame; restart before anything else.
    Kept,
    Deadline,
    Url,
    /// No frame to hold the pass's buffers.
    Loan,
    /// No frame to hold the TLS session.
    Client,
    /// No Hub, a lost connection, or a reader that could not start TLS or ran
    /// out of memory in it, before the endpoint was accepted.
    Connect,
    Trust(Refusal),
    OfficialTrust,
    /// TLS was refused before the endpoint's trust decision, or opened without it.
    Unverified,
    /// The connection was over before this request.
    Closed,
    Transport,
    Status(u16, bool),
    ChallengeRefused,
    Oversize,
}

pub struct HubPass<'pass> {
    pass: Pass<'pass, Link<'pass>>,
    refusal: &'pass Cell<Option<Refusal>>,
    official: bool,
}

impl HubPass<'_> {
    /// Requests of which at least one byte was offered over an accepted TLS link.
    pub fn remaining_ms(&mut self) -> u32 { self.pass.remaining_ms() }
    pub fn requests(&self) -> u32 { self.pass.requests() }

    #[inline(never)]
    pub fn open(&mut self) -> Result<(), HubFailure> {
        let result = self.pass.open();
        self.checked(result)
    }

    /// POST `body` to `path` and read the whole reply. One copy for every
    /// call of the pass.
    #[inline(never)]
    pub fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, HubFailure> {
        let result = self.pass.post(path, body, reply);
        self.checked(result)
    }

    pub fn post_response(&mut self, path: &str, body: &[u8], reply: &mut [u8])
        -> Result<newt_core::hub_http::Response, HubFailure> {
        let result = self.pass.post_response(path, body, reply);
        self.checked(result)
    }

    fn checked<T>(&self, result: Result<T, Failure>) -> Result<T, HubFailure> {
        if let Some(refusal) = self.refusal.get() {
            return Err(if self.official { HubFailure::OfficialTrust } else { HubFailure::Trust(refusal) });
        }
        result.map_err(|failure| match failure {
            Failure::Deadline => HubFailure::Deadline,
            Failure::Url => HubFailure::Url,
            Failure::Connect => HubFailure::Connect,
            Failure::Unverified if self.official => HubFailure::OfficialTrust,
            Failure::Unverified => HubFailure::Unverified,
            Failure::Closed => HubFailure::Closed,
            Failure::Transport => HubFailure::Transport,
            Failure::Status(status, keep) => HubFailure::Status(status, keep),
            Failure::Oversize => HubFailure::Oversize,
        })
    }
}

impl Https<'_> {
    /// Run one pass against `origin`. Call `limit` first, as Check does.
    pub fn hub_pass<R>(&mut self, origin: &Origin, trust: &Trust, clock: &mut dyn Clock,
        work: impl FnOnce(&mut HubPass<'_>) -> R,
    ) -> Result<R, HubFailure> {
        let mut work = Some(work);
        let mut out = None;
        self.hub_pass_dyn(origin, trust, clock, &mut |pass| {
            if let Some(work) = work.take() {
                out = Some(work(pass));
            }
        })?;
        out.ok_or(HubFailure::Client)
    }

    #[inline(never)]
    fn hub_pass_dyn(&mut self, origin: &Origin, trust: &Trust, clock: &mut dyn Clock,
        work: &mut dyn FnMut(&mut HubPass<'_>),
    ) -> Result<(), HubFailure> {
        if self.kept { return Err(HubFailure::Kept); }
        let official = matches!(trust, Trust::Ca);
        let floor = if official {
            if origin.as_str() != OFFICIAL_ORIGIN { return Err(HubFailure::OfficialTrust); }
            Some(self.hub_floor.ok_or(HubFailure::OfficialTrust)?)
        } else { None };
        let authority = origin.as_str().strip_prefix("https://").ok_or(HubFailure::Url)?;
        let port = port(authority).ok_or(HubFailure::Url)?;
        #[cfg(not(feature = "a4"))]
        if !self.lent {
            if !tls_frame::matches(self.frame.as_ptr()) { crate::app_power::stop(); }
            // SAFETY: this Https holds the exclusive fixed-frame borrow.
            self.lent = unsafe { tls_frame::lend_hub(self.frame.as_ptr()) };
            self.sessions = self.sessions.wrapping_add(u32::from(self.lent));
        }
        self.close_client();
        // On X3 the session lives in the loan. A4's connection owns its session.
        #[cfg(not(feature = "a4"))]
        if !self.lent { return Err(HubFailure::Client); }
        let refusal = Cell::new(None);
        let leaf = Cell::new(None);
        let decide = |seen: Seen<'_>, dates: Option<Validity>| {
            if let Some(floor) = floor {
                let accepted = dates.filter(|dates| seen.chain && seen.hostname && floor.allows(*dates));
                leaf.set(accepted);
                refusal.set(accepted.is_none().then_some(Refusal::UntrustedTime));
                return accepted.is_some();
            }
            let verdict = trust::check(origin, trust, &Handshake {
                origin: origin.as_str(),
                chain: seen.chain,
                hostname: seen.hostname,
                // The reader has no trusted time source, and server HTTP time never counts.
                dates: Dates::Unchecked,
                leaf_spki: trust::spki_digest(seen.leaf_spki),
            });
            refusal.set(verdict.err());
            verdict.is_ok()
        };
        let hook = Hook::new(official, &decide);
        hook.mark(Phase::Base);
        #[cfg(feature = "hub-demo")]
        let tls_done_ms = Cell::new(None);
        let link = Link {
            https: self,
            clock,
            host: origin.host(),
            port,
            hook: &hook,
            connection: None,
            official: floor.map(|floor| (floor, &leaf)),
            #[cfg(feature = "hub-demo")]
            tls_done_ms: &tls_done_ms,
        };
        let mut pass = HubPass { pass: Pass::new(link, authority), refusal: &refusal, official };
        work(&mut pass);
        // Trust boundary: only a CA-verified official Hub session may feed the
        // RTC. Pinned/LAN servers and refused handshakes never populate time.
        let time = if official && refusal.get().is_none() && pass.pass.wire().verified() {
            pass.pass.network_time()
        } else {
            NetworkTime { seconds: 0, at_ms: 0 }
        };
        // Ends the connection and clears the session, while the frame is lent.
        drop(pass);
        #[cfg(feature = "hub-trace")]
        { self.lows = hook.marks(); }
        #[cfg(feature = "hub-demo")]
        { self.hub_tls_done_ms = tls_done_ms.get(); }
        Http::close(self);
        if self.kept { return Err(HubFailure::Kept); }
        if time.seconds != 0
            && let Some(clock) = self.hub_clock
        {
            clock.set(time);
        }
        Ok(())
    }
}

#[cfg(feature = "hub-demo")]
impl Https<'_> {
    /// Monotonic ms when the pass's TLS handshake first completed.
    pub fn hub_tls_done_ms(&self) -> Option<u32> { self.hub_tls_done_ms }
}

#[cfg(feature = "hub-trace")]
impl Https<'_> {
    /// The last pass's stack lows, by phase.
    pub fn hub_lows(&self) -> [u32; 5] { self.lows }
}

/// The pass's wire. `hub_pass` lends the frame before it and reclaims the
/// frame after it drops.
struct Link<'pass> {
    https: &'pass Https<'pass>,
    clock: &'pass mut dyn Clock,
    host: &'pass str,
    port: u16,
    hook: &'pass Hook<'pass>,
    connection: Option<Connection<'pass>>,
    official: Option<(&'pass Floor, &'pass Cell<Option<Validity>>)>,
    #[cfg(feature = "hub-demo")]
    tls_done_ms: &'pass Cell<Option<u32>>,
}

impl Wire for Link<'_> {
    fn left(&mut self) -> u32 { self.https.remaining(self.clock) }
    fn now(&mut self) -> u32 { self.clock.millis() }

    fn connect(&mut self, left: u32) -> Step {
        if self.connection.is_none() {
            // SAFETY: hub_pass lent the frame and drops this link before it reclaims it.
            self.connection = unsafe { Connection::open(self.host, self.port, self.hook) };
        }
        // The handshake runs here.
        let step = self.connection.as_mut().map_or(Step::Failed, |connection| connection.connect(left));
        if matches!(step, Step::Done(_)) && self.hook.accepted()
            && let Some((floor, leaf)) = self.official
            && let Some(leaf) = leaf.get()
        {
            floor.connected(leaf);
        }
        #[cfg(feature = "hub-demo")]
        if matches!(step, Step::Done(_)) && self.tls_done_ms.get().is_none() {
            self.tls_done_ms.set(Some(self.clock.millis()));
        }
        self.hook.mark(Phase::Open);
        step
    }

    fn verified(&self) -> bool { self.hook.accepted() }

    fn quiet(&mut self) -> bool { self.connection.as_mut().is_some_and(Connection::quiet) }

    fn write(&mut self, bytes: &[u8]) -> Step {
        let step = self.connection.as_mut().map_or(Step::Failed, |connection| connection.write(bytes));
        self.hook.mark(Phase::Write);
        step
    }

    fn read(&mut self, bytes: &mut [u8]) -> Step {
        let step = self.connection.as_mut().map_or(Step::Failed, |connection| connection.read(bytes));
        self.hook.mark(Phase::Read);
        step
    }

    fn wait(&mut self, step: Step, left: u32) {
        if let Some(connection) = &mut self.connection { connection.wait(step, left); }
    }

    fn pace(&mut self, left: u32) { crate::app_power::delay_ms(PACE_MS.min(left)); }

    fn close(&mut self) { self.connection = None; }
}

/// The authority's port, or HTTPS's own.
fn port(authority: &str) -> Option<u16> {
    let after_host = authority.rfind(']').map_or(authority, |end| &authority[end..]);
    after_host.split_once(':').map_or(Some(443), |(_, port)| port.parse().ok())
}
