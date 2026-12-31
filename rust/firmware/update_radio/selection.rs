// SPDX-License-Identifier: MIT
//! One inventory snapshot per online request. Only the selected credential
//! leaves storage, and only the addressed callback can run the service.
use super::{JoinDuty, Ports, WifiJoinReport, WifiRun, join_wifi_network_with};
use crate::{update_native::{JoinScope, Sdk}, update_runtime::FlashFence, update_state::State,
    update_ui::NetworkUi, wifi_secrets::{SecretBytes, Wipe}};
use newt_core::{wifi_network_select::{self, Candidates, Failure, Purpose, Radio, Report, Saved, Window},
    wifi_network_store::{NONCE_BYTES, hint::WifiHintTarget, multi::{MAX_NETWORKS, WifiSlotIndex},
        workflow::{Secret, WifiChoice}}};
use newt_device_ui::update::WifiJoin;
use newt_native_storage::reading_state::StateFacts;

pub(crate) struct Networks {
    pub start_ms: u32,
    pub session: u64,
    pub saved: [Saved; MAX_NETWORKS],
    pub count: usize,
    pub nonces: [[u8; NONCE_BYTES]; MAX_NETWORKS],
    pub hint: Option<u8>,
}

pub(crate) enum Caller {
    Manual,
    #[cfg(feature = "hub")]
    Hub(Purpose),
}

type Work<'a, 'io, 'sdk> = dyn FnMut(&mut NetworkUi<'io, 'sdk>, &mut StateFacts, &mut JoinScope<'_>, JoinDuty) + 'a;

impl Networks {
    pub fn join_with_parts(&self, ui: &mut NetworkUi<'_, '_>, state: &mut State, sdk: &mut Sdk,
        caller: Caller, work: &mut dyn FnMut(&mut newt_c3_board::Board<'_>, &mut crate::update_ui::Parts<'_, '_>,
            &mut StateFacts, &mut JoinScope<'_>, JoinDuty),
    ) -> WifiJoinReport {
        self.join(ui, state, sdk, caller, &mut |ui, facts, ports, duty| {
            ui.with_parts(|board, parts| work(board, parts, facts, ports, duty))
        })
    }

    pub fn join<'io, 'sdk>(&self, ui: &mut NetworkUi<'io, 'sdk>, state: &mut State, sdk: &mut Sdk,
        caller: Caller, work: &mut Work<'_, 'io, 'sdk>,
    ) -> WifiJoinReport {
        let purpose = match caller {
            Caller::Manual => Purpose::Manual,
            #[cfg(feature = "hub")]
            Caller::Hub(purpose) => purpose,
        };
        let mut radio = Station { ui, state, sdk, networks: self, work, caller, last: WifiJoinReport::not_started() };
        let saved = &self.saved[..self.count];
        // A single network (including a manually saved open one) needs no scan.
        let discover = self.hint.is_none() && saved.iter().filter(|m| m.secured).count() > 1;
        if let Ok(index) = wifi_network_select::select(&mut radio, self.start_ms, purpose, saved, self.hint, discover) {
            radio.state.remember_network(&mut radio.ui.bus.board, self.session, self.target(index));
        }
        radio.last
    }

    fn target(&self, index: u8) -> WifiHintTarget {
        let index = WifiSlotIndex::ALL[usize::from(index)];
        WifiHintTarget { index, nonce: self.nonces[index.as_usize()] }
    }
}

struct Station<'a, 'io, 'sdk> {
    ui: &'a mut NetworkUi<'io, 'sdk>,
    state: &'a mut State,
    sdk: &'a mut Sdk,
    networks: &'a Networks,
    work: &'a mut Work<'a, 'io, 'sdk>,
    caller: Caller,
    last: WifiJoinReport,
}

impl Station<'_, '_, '_> {
    fn report(&mut self, result: Result<(), Failure>) -> Report {
        let run = &mut self.last.run;
        let fenced = self.sdk.flash_fenced_for_wifi();
        if result == Err(Failure::Teardown) || fenced || run.error != 0 {
            // Preserve cleanup uncertainty through the caller's final exit audit.
            run.ok(-1);
            #[cfg(feature = "a4")]
            { run.audit.interrupted_dirty = true; }
        }
        let clean_teardown = self.sdk.finished(run, true) && run.error == 0;
        Report { result, clean_teardown, fenced }
    }
}

impl Radio for Station<'_, '_, '_> {
    fn millis(&self) -> u32 { self.sdk.millis() }

    fn join(&mut self, member: &Saved, window: Window) -> Report {
        let mut password = SecretBytes::empty();
        let mut network = WifiChoice::default();
        let target = self.networks.target(member.index);
        if !self.state.open_network(&mut self.ui.bus.board, self.sdk, self.networks.session,
            target, member, &mut network, &mut password) {
            return self.report(Err(Failure::Driver));
        }
        if window.remaining(self.millis()) == 0 { return self.report(Err(Failure::Timeout)); }
        self.last = self.sdk.with_join(|ports| {
            ports.window = Some(window);
            let mut duty = |ports: &mut JoinScope<'_>, duty| (self.work)(self.ui, &mut self.state.facts, ports, duty);
            match self.caller {
                Caller::Manual => join_wifi_network_with(&network, &mut password, ports, &mut duty),
                #[cfg(feature = "hub")]
                Caller::Hub(_) => crate::hub_entropy::join(&network, &mut password, ports, &mut duty),
            }
        });
        password.clear(&Wipe);
        // A service failure still proves the address. The caller owns its
        // outcome, so it can never become a pre-address miss here.
        self.report(match self.last.result {
            WifiJoin::Connected => Ok(()),
            WifiJoin::NotFound => Err(Failure::NoAp),
            WifiJoin::WrongPassword => Err(Failure::WrongPassword),
            WifiJoin::NoAddress => Err(Failure::NoAddress),
            WifiJoin::TimedOut => Err(Failure::Timeout),
            WifiJoin::Failed if self.last.reason != 0 => Err(Failure::Disconnected),
            _ => Err(Failure::Driver),
        })
    }

    fn scan(&mut self, window: Window, candidates: &mut Candidates<'_>) -> Report {
        let mut run = WifiRun::new();
        run.window = Some(window);
        run.open(self.sdk);
        run.start(self.sdk, None);
        let result = if run.started {
            self.sdk.scan_candidates(window, candidates)
        } else { Err(Failure::Driver) };
        run.stop(self.sdk);
        if run.event_loop { run.delete_loop(self.sdk); }
        self.last.run = run;
        self.report(result)
    }
}
