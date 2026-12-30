// SPDX-License-Identifier: MIT
//! Short SD/NVS loans on either side of a direct join. No open transaction
//! or plaintext copy crosses the radio interval.
use super::*;
use crate::{update_native::Sdk, update_runtime::{FlashFence, WifiRandom}};
use newt_core::{durable::Load, wifi_network_store::{
    hint::{WifiHintTarget, load_wifi_hint, save_wifi_hint_in_session},
    multi::{MultiWifiKeyBackend, WifiCardBackend, ops::*},
    workflow::{Cipher, WifiCommit},
}};
use newt_device_ui::update::{Menu, UpdatePage};

pub(crate) enum Pending {
    Test(WifiHintTarget),
    Save(StagedWifiNetwork),
}

impl State {
    fn with_wifi<R>(&mut self, board: &mut Board<'_>, op: impl FnOnce(
        &mut dyn WifiCardBackend, &mut dyn MultiWifiKeyBackend, &mut Work<'_>,
    ) -> R) -> R {
        let Self { nvs, card, facts } = self;
        nvs.with_ports(|mut card_port, mut key_port| {
            let mut keys = NvsWifiKeyBackend::new(&mut key_port);
            with_state_parts(board, &mut card_port, card, facts, |store| {
                with_work(|work| op(store, &mut keys, work))
            })
        })
    }

    pub(crate) fn saved_networks(&mut self, board: &mut Board<'_>, view: &mut UpdateView<'_>, sdk: &Sdk) {
        self.with_wifi(board, |card, keys, work| {
            let session = card.card_session();
            let inventory = scan_wifi_inventory(card, keys, &mut sdk.cipher(), &Scopes, &Wipe, work);
            let hint = match load_wifi_hint(card) {
                Load::Loaded(hint) => hint.target,
                _ => None,
            };
            let current = session.filter(|_| card.card_session() == session).unwrap_or(0);
            view.show_saved(&inventory, current, hint);
        });
    }

    pub(crate) fn prepare(&mut self, board: &mut Board<'_>, view: &mut UpdateView<'_>, sdk: &mut Sdk)
        -> Option<Pending>
    {
        view.commit = WifiCommit::NotSaved;
        if sdk.flash_fenced_for_wifi() { return None; }
        let mut cipher = sdk.cipher();
        self.with_wifi(board, |card, keys, work| {
            let inventory = scan_wifi_inventory(card, keys, &mut cipher, &Scopes, &Wipe, work);
            if inventory.fingerprint() != view.manager.fingerprint
                || card.card_session() != Some(view.manager.session) { return None; }
            if view.forgetting && view.manager.menu == Menu::ConfirmAll {
                view.commit = forget(card, keys, &mut cipher, work, view.manager.menu, b"");
                return None;
            }
            if !inventory.is_readable() { return None; }
            let Ok(name) = core::ffi::CStr::from_bytes_until_nul(&view.joining.name) else { return None };
            let ssid = name.to_bytes();
            let member = inventory.entries.iter().flatten().find(|e| e.ssid_bytes() == ssid);
            if view.page == UpdatePage::Join {
                let entry = member?;
                let mut choice = WifiChoice::default();
                let report = restore_wifi_slot(card, keys, &mut cipher, &Scopes, &Wipe, entry.index(),
                    &mut choice, Some(&mut view.password), work);
                if report.opened && report.nonce == *entry.nonce() && choice.name == view.joining.name
                    && card.card_session() == Some(view.manager.session) {
                    return Some(Pending::Test(WifiHintTarget { index: entry.index(), nonce: report.nonce }));
                }
                return None;
            }
            if view.forgetting {
                view.commit = forget(card, keys, &mut cipher, work, view.manager.menu, ssid);
                return None;
            }
            if member.is_some() != (view.manager.menu == Menu::Change) {
                view.menu(Menu::AlreadySaved);
                return None;
            }
            // Only a requested save may repair legacy Forget before staging.
            if !inventory.is_complete() {
                let (_, failed) = repair_unmirrored_tombstones(card);
                if failed != 0 || card.card_session() != Some(view.manager.session) {
                    view.commit = WifiCommit::Unconfirmed;
                    return None;
                }
            }
            let mut random = WifiRandom { entropy: &mut view.entropy, ports: sdk };
            let mut staged = None;
            match stage_wifi_network(card, keys, &mut cipher, &mut random, &Scopes, &Wipe,
                ssid, &view.password, work, &mut staged) {
                Ok(_) => staged.map(Pending::Save),
                Err(StageError::KeyCommit(result)) => { view.commit = result; None }
                Err(_) => None,
            }
        })
    }

    pub(crate) fn connected(&mut self, board: &mut Board<'_>, view: &mut UpdateView<'_>,
        sdk: &Sdk, pending: Pending,
    ) {
        self.with_wifi(board, |card, keys, work| {
            if card.card_session() != Some(view.manager.session) { return; }
            let target = match pending {
                Pending::Test(target) => target,
                Pending::Save(staged) => {
                    view.commit = commit_staged_wifi_network(card, keys, &mut sdk.cipher(), &Scopes,
                        &Wipe, &staged, work);
                    if view.commit != WifiCommit::Saved { return; }
                    view.saved = WifiChoice { saved: true, name: view.joining.name };
                    WifiHintTarget { index: staged.index(), nonce: *staged.nonce() }
                }
            };
            // This disposable hint cannot change the outcome of a verified save or join.
            let _ = save_wifi_hint_in_session(card, view.manager.session, target);
        });
    }
}

fn forget(card: &mut dyn WifiCardBackend, keys: &mut dyn MultiWifiKeyBackend, cipher: &mut dyn Cipher,
    work: &mut Work<'_>, menu: Menu, ssid: &[u8],
) -> WifiCommit {
    if menu == Menu::ConfirmAll {
        return match forget_all_wifi_networks(card, keys, &Scopes, &Wipe, work).status {
            ForgetAllStatus::Completed => WifiCommit::Saved,
            ForgetAllStatus::UnreadableInventory => WifiCommit::NotSaved,
            ForgetAllStatus::Incomplete => WifiCommit::Unconfirmed,
        };
    }
    let r = forget_wifi_ssid(card, keys, cipher, &Scopes, &Wipe, ssid, work);
    if r.unconfirmed_mask | r.unresolved_mask | r.hint_unconfirmed_mask != 0 {
        WifiCommit::Unconfirmed
    } else if r.removed_mask == 0 { WifiCommit::NotSaved }
    else if r.removed_mask != r.matched_mask { WifiCommit::Unconfirmed }
    else { WifiCommit::Saved }
}
