// SPDX-License-Identifier: MIT
//! The Hub's entropy: the joined radio's hardware draws. The refusals and the
//! latch are `newt_hub_protocol::crypto::RadioEntropy`'s.
#![forbid(unsafe_code)]
use crate::update_radio::{self, JoinDuty, JoinPorts, WifiJoinReport};
use crate::wifi_secrets::SecretBytes;
use newt_core::wifi_network_store::workflow::WifiChoice;
use newt_hub_protocol::crypto::{Error, NetworkEntropy, RadioEntropy, RadioPort};

/// The join's own ports, so this cannot outlive the online duty.
pub struct JoinedRadio<'join, P: ?Sized>(&'join mut P);

impl<P: JoinPorts + ?Sized> RadioPort for JoinedRadio<'_, P> {
    /// The address stays set after the link drops; only the reason tells.
    fn up(&self) -> bool { self.0.addressed() && self.0.disconnect_reason() == 0 }
    fn draw(&mut self, block: &mut [u8; 32]) { self.0.radio_draw(block); }
}

/// Wi-Fi power saving. Whether the C3's generator is still a true source
/// under it is open (SLICE-2B), so no draw runs with it on.
pub trait PowerSave {
    fn disable_power_save(&mut self);
    /// Off for the rest of the join: 0 once the radio stays awake.
    fn power_save_off(&mut self) -> i32;
}

/// All Hub joins turn power saving off before association. The entropy
/// source still checks the SDK result when a joined reader asks to draw.
pub fn join<P: JoinPorts + PowerSave>(
    network: &WifiChoice, password: &mut SecretBytes<64>, ports: &mut P,
    work: &mut dyn FnMut(&mut P, JoinDuty),
) -> WifiJoinReport {
    update_radio::join_wifi_network_with(network, password, ports, &mut |ports, duty| {
        if matches!(duty, JoinDuty::Started) { ports.disable_power_save(); }
        work(ports, duty);
    })
}

/// Open once, in `JoinDuty::Online`, before anything is sealed or signed.
/// Power saving goes off first; a radio that keeps it opens nothing.
pub fn open<P: JoinPorts + PowerSave + ?Sized>(ports: &mut P) -> Result<NetworkEntropy<RadioEntropy<JoinedRadio<'_, P>>>, Error> {
    if ports.power_save_off() != 0 {
        return Err(Error::Entropy);
    }
    RadioEntropy::open(JoinedRadio(ports))
}
