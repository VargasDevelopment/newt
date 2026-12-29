// SPDX-License-Identifier: MIT
//! Separate-boot update mode request record policy.
//! The owner lends separate fields of its existing empty SD resume record.
//! This module neither owns retained storage nor authorizes a save or restart.
#![forbid(unsafe_code)]

const UPDATE_MAGIC: u32 = 0x5544_574e;
const WIFI_MAGIC: u32 = 0x5744_574e;
const BOOKS_AFTER_ADD_MAGIC: u32 = 0x4c44_574e;
const ADD_BOOKS_MAGIC: u32 = 0x4244_574e;
const QUICK_START_WIFI_MAGIC: u32 = 0x5144_574e;
#[cfg(feature = "hub")]
const HUB_SYNC_MAGIC: u32 = 0x4844_574e;
#[cfg(feature = "hub")]
const HUB_JOIN_MAGIC: u32 = 0x4a44_574e;
#[cfg(feature = "hub")]
const HUB_SETUP_MAGIC: u32 = 0x5344_574e;
#[cfg(feature = "hub")]
const HUB_FORGET_MAGIC: u32 = 0x4644_574e;
#[cfg(feature = "hub")]
const HUB_DETAILS_MAGIC: u32 = 0x4944_574e;
#[cfg(feature = "hub")]
const HUB_REMOVE_MAGIC: u32 = 0x4d44_574e;
#[cfg(feature = "hub")]
const HUB_UPGRADE_MAGIC: u32 = 0x5044_574e;
#[cfg(feature = "hub")]
const HUB_RETURN_MAGIC: u32 = 0x5244_574e;
#[cfg(feature = "hub")]
const SETTINGS_AFTER_HUB_MAGIC: u32 = 0x5444_574e;

/// One-shot Sync feedback carried across the return restart in the same
/// retained word as `HubReturn`. Feedback only: lost on power loss.
#[cfg(feature = "hub")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum HubSyncResult {
    #[default]
    None = 0,
    /// The place and the reading history are both on the Hub and here.
    Synced = 1,
    /// The place synced. The reading history could not be confirmed.
    HistoryUnconfirmed = 2,
    Unreachable = 3,
    Absent = 4,
    Stopped = 5,
    SaveUnconfirmed = 6,
    CouldNotStart = 7,
    SyncUnconfirmed = 8,
    UnknownNewt = 9,
    OfficialTrust = 10,
    WifiNeeded = 11,
    SetupNeeded = 12,
    BookNotReady = 13,
    LocalSaveUnconfirmed = 14,
    EpochUpdated = 15,
    /// The history synced, and another Newt's place waits on the card. The
    /// reading boot offers it, or finds it on the shown page and reports.
    OfferWaiting = 16,
    /// As `OfferWaiting`, but the history could not be confirmed.
    OfferHistoryUnconfirmed = 17,
    /// As `OfferWaiting`, but the place is not the Hub's newest.
    OldOfferWaiting = 18,
    /// Neither of them is confirmed.
    OldOfferHistoryUnconfirmed = 19,
    /// The history synced. The place could not be confirmed.
    PlaceUnconfirmed = 20,
}

#[cfg(feature = "hub")]
impl HubSyncResult {
    const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::None),
            1 => Some(Self::Synced),
            2 => Some(Self::HistoryUnconfirmed),
            3 => Some(Self::Unreachable),
            4 => Some(Self::Absent),
            5 => Some(Self::Stopped),
            6 => Some(Self::SaveUnconfirmed),
            7 => Some(Self::CouldNotStart),
            8 => Some(Self::SyncUnconfirmed),
            9 => Some(Self::UnknownNewt),
            10 => Some(Self::OfficialTrust),
            11 => Some(Self::WifiNeeded),
            12 => Some(Self::SetupNeeded),
            13 => Some(Self::BookNotReady),
            14 => Some(Self::LocalSaveUnconfirmed),
            15 => Some(Self::EpochUpdated),
            16 => Some(Self::OfferWaiting),
            17 => Some(Self::OfferHistoryUnconfirmed),
            18 => Some(Self::OldOfferWaiting),
            19 => Some(Self::OldOfferHistoryUnconfirmed),
            20 => Some(Self::PlaceUnconfirmed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum UpdateModeRequest {
    #[default]
    None,
    Update,
    Wifi,
    QuickStartWifi,
    AddBooks,
    BooksAfterAddBooks,
    /// The Hub network boot. It connects only if the durable Hub journal says
    /// so; the request word alone never authorizes a connection.
    #[cfg(feature = "hub")]
    HubSync,
    #[cfg(feature = "hub")]
    HubSetup,
    #[cfg(feature = "hub")]
    HubJoin,
    #[cfg(feature = "hub")]
    HubForget,
    #[cfg(feature = "hub")]
    HubDetails,
    #[cfg(feature = "hub")]
    HubRemove,
    #[cfg(feature = "hub")]
    HubRemoveRetry(u8),
    #[cfg(feature = "hub")]
    HubUpgrade,
    #[cfg(feature = "hub")]
    HubUpgradeRetry(u8),
    /// Back from the Hub network boot: a reading boot that reopens the saved
    /// page as a power-on boot would. Not an update request.
    #[cfg(feature = "hub")]
    HubReturn(HubSyncResult),
    /// Done on a Settings Sync screen: a reading boot that opens Settings at
    /// its Sync row. Not an update request.
    #[cfg(feature = "hub")]
    SettingsAfterHub,
}

/// Write in source order, on fields lent only after the owner's exit guard.
/// `None` maps to `Update` as the fallback magic.
pub fn request(
    magic: &mut u32,
    version: &mut u32,
    checksum: &mut u32,
    page: UpdateModeRequest,
) {
    let requested = match page {
        UpdateModeRequest::BooksAfterAddBooks => BOOKS_AFTER_ADD_MAGIC,
        UpdateModeRequest::AddBooks => ADD_BOOKS_MAGIC,
        UpdateModeRequest::Wifi => WIFI_MAGIC,
        UpdateModeRequest::QuickStartWifi => QUICK_START_WIFI_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubSync => HUB_SYNC_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubSetup => HUB_SETUP_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubJoin => HUB_JOIN_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubForget => HUB_FORGET_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubDetails => HUB_DETAILS_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubRemove => HUB_REMOVE_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubRemoveRetry(attempt @ 1..=3) => HUB_REMOVE_MAGIC + u32::from(attempt),
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubUpgrade => HUB_UPGRADE_MAGIC,
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubUpgradeRetry(attempt @ 1..=3) => HUB_UPGRADE_MAGIC + u32::from(attempt),
        #[cfg(feature = "hub")]
        UpdateModeRequest::HubReturn(result) => HUB_RETURN_MAGIC + u32::from(result as u8),
        #[cfg(feature = "hub")]
        UpdateModeRequest::SettingsAfterHub => SETTINGS_AFTER_HUB_MAGIC,
        _ => UPDATE_MAGIC,
    };
    *magic = 0;
    *version = requested;
    *checksum = !requested;
}

/// Consume a valid empty-record request on every reset; honor only software.
/// Invalid requests and nonempty resume records leave all three fields intact.
pub fn take(
    magic: &mut u32,
    version: &mut u32,
    checksum: &mut u32,
    software_restart: bool,
) -> UpdateModeRequest {
    let page = match *version {
        UPDATE_MAGIC => UpdateModeRequest::Update,
        BOOKS_AFTER_ADD_MAGIC => UpdateModeRequest::BooksAfterAddBooks,
        ADD_BOOKS_MAGIC => UpdateModeRequest::AddBooks,
        WIFI_MAGIC => UpdateModeRequest::Wifi,
        QUICK_START_WIFI_MAGIC => UpdateModeRequest::QuickStartWifi,
        #[cfg(feature = "hub")]
        HUB_SYNC_MAGIC => UpdateModeRequest::HubSync,
        #[cfg(feature = "hub")]
        HUB_SETUP_MAGIC => UpdateModeRequest::HubSetup,
        #[cfg(feature = "hub")]
        HUB_JOIN_MAGIC => UpdateModeRequest::HubJoin,
        #[cfg(feature = "hub")]
        HUB_FORGET_MAGIC => UpdateModeRequest::HubForget,
        #[cfg(feature = "hub")]
        HUB_DETAILS_MAGIC => UpdateModeRequest::HubDetails,
        #[cfg(feature = "hub")]
        HUB_REMOVE_MAGIC => UpdateModeRequest::HubRemove,
        #[cfg(feature = "hub")]
        word if (HUB_REMOVE_MAGIC + 1..=HUB_REMOVE_MAGIC + 3).contains(&word) =>
            UpdateModeRequest::HubRemoveRetry((word - HUB_REMOVE_MAGIC) as u8),
        #[cfg(feature = "hub")]
        HUB_UPGRADE_MAGIC => UpdateModeRequest::HubUpgrade,
        #[cfg(feature = "hub")]
        word if (HUB_UPGRADE_MAGIC + 1..=HUB_UPGRADE_MAGIC + 3).contains(&word) =>
            UpdateModeRequest::HubUpgradeRetry((word - HUB_UPGRADE_MAGIC) as u8),
        #[cfg(feature = "hub")]
        SETTINGS_AFTER_HUB_MAGIC => UpdateModeRequest::SettingsAfterHub,
        #[cfg(feature = "hub")]
        word if word >= HUB_RETURN_MAGIC => match HubSyncResult::from_code(word - HUB_RETURN_MAGIC) {
            Some(result) => UpdateModeRequest::HubReturn(result),
            None => UpdateModeRequest::None,
        },
        _ => UpdateModeRequest::None,
    };
    if *magic != 0 || page == UpdateModeRequest::None || *checksum != !*version {
        return UpdateModeRequest::None;
    }
    *version = 0;
    *checksum = 0;
    if software_restart { page } else { UpdateModeRequest::None }
}

#[cfg(all(test, feature = "hub"))]
mod hub_result_tests {
    use super::*;

    #[test]
    fn a_settings_sync_request_or_return_is_consumed_once_and_lost_on_a_cold_reset() {
        for setup in [UpdateModeRequest::SettingsAfterHub, UpdateModeRequest::HubSetup, UpdateModeRequest::HubJoin, UpdateModeRequest::HubForget, UpdateModeRequest::HubDetails, UpdateModeRequest::HubRemove,
            UpdateModeRequest::HubRemoveRetry(1), UpdateModeRequest::HubRemoveRetry(2), UpdateModeRequest::HubRemoveRetry(3),
            UpdateModeRequest::HubUpgrade, UpdateModeRequest::HubUpgradeRetry(1), UpdateModeRequest::HubUpgradeRetry(2), UpdateModeRequest::HubUpgradeRetry(3)] {
            for software in [true, false] {
                let (mut magic, mut version, mut checksum) = (0, 0, 0);
                request(&mut magic, &mut version, &mut checksum, setup);
                let expected = if software { setup } else { UpdateModeRequest::None };
                assert_eq!(take(&mut magic, &mut version, &mut checksum, software), expected);
                assert_eq!(take(&mut magic, &mut version, &mut checksum, true), UpdateModeRequest::None);
            }
        }
    }

    #[test]
    fn hub_return_carries_each_result_across_software_restart_and_clears_on_power_loss() {
        for result in [
            HubSyncResult::None,
            HubSyncResult::Synced,
            HubSyncResult::HistoryUnconfirmed,
            HubSyncResult::Unreachable,
            HubSyncResult::Absent,
            HubSyncResult::Stopped,
            HubSyncResult::SaveUnconfirmed,
            HubSyncResult::CouldNotStart,
            HubSyncResult::SyncUnconfirmed,
            HubSyncResult::UnknownNewt,
            HubSyncResult::OfficialTrust,
            HubSyncResult::WifiNeeded,
            HubSyncResult::SetupNeeded,
            HubSyncResult::BookNotReady,
            HubSyncResult::LocalSaveUnconfirmed,
            HubSyncResult::EpochUpdated,
            HubSyncResult::OfferWaiting,
            HubSyncResult::OfferHistoryUnconfirmed,
            HubSyncResult::OldOfferWaiting,
            HubSyncResult::OldOfferHistoryUnconfirmed,
            HubSyncResult::PlaceUnconfirmed,
        ] {
            let (mut magic, mut version, mut checksum) = (0x1234, 0, 0);
            request(&mut magic, &mut version, &mut checksum, UpdateModeRequest::HubReturn(result));
            assert_eq!(magic, 0);
            assert_eq!(take(&mut magic, &mut version, &mut checksum, true), UpdateModeRequest::HubReturn(result));
            assert_eq!((version, checksum), (0, 0), "consumed once");

            // Power loss clears the word and reports no return result.
            request(&mut magic, &mut version, &mut checksum, UpdateModeRequest::HubReturn(result));
            assert_eq!(take(&mut magic, &mut version, &mut checksum, false), UpdateModeRequest::None);
            assert_eq!((version, checksum), (0, 0));
        }

        // Unknown result code past the closed set is rejected untouched.
        const UNKNOWN_RETURN: u32 = HUB_RETURN_MAGIC + HubSyncResult::PlaceUnconfirmed as u32 + 1;
        let (mut magic, mut version, mut checksum) = (0, UNKNOWN_RETURN, !UNKNOWN_RETURN);
        assert_eq!(take(&mut magic, &mut version, &mut checksum, true), UpdateModeRequest::None);
        assert_eq!(version, UNKNOWN_RETURN);
    }
}
