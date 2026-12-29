// SPDX-License-Identifier: MIT
//! Everything Hub setup, pairing, removal and upgrade can tell the reader.

/// Each notice travels as one byte, not a pointer and length: setup's many
/// `Result`s return one in a register and move their byte arrays whole.
macro_rules! notices {
    ($($name:ident = $text:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[expect(non_camel_case_types, reason = "call sites read these as the constants they are")]
        pub(crate) enum Notice { $($name),* }

        impl Notice {
            pub(super) const fn text(self) -> &'static [u8] {
                match self { $(Self::$name => $text),* }
            }
        }
    };
}

notices! {
    NEED_FILE = b"Copy a new Sync file from Newt Hub to the card.";
    NO_WIFI = b"Sync needs Wi-Fi. Add a network in Settings.";
    WIFI_FAILED = b"Couldn't join Wi-Fi.";
    PREPARING = b"Preparing secure setup...";
    MAIN_EXPIRED = b"Pairing timed out. Choose Add another Newt to try again.";
    CONNECTING_WIFI = b"Connecting to Wi-Fi...";
    CONTACTING_HUB = b"Contacting Newt Hub...";
    CONNECTING_MAIN = b"Connecting to your main Newt...";
    WAITING_FOR_MAIN = b"Now choose Add another Newt on your main Newt.";
    WAITING_MAIN_FINISH = b"Waiting for your main Newt...";
    WAITING_OTHER_FINISH = b"Waiting for the other Newt...";
    FINISHING = b"Finishing setup...";
    DIFFERENT = b"The numbers didn't match. Try pairing again.";
    CANCELLING = b"Cancelling pairing...";
    NETWORK = b"Couldn't reach Newt Hub.";
    WRONG_HUB = b"Couldn't verify Newt Hub. Nothing was sent.";
    UNCONFIRMED = b"Setup couldn't be confirmed. Try Set up again.";
    NOT_READY = b"Sync couldn't be set up.";
    NO_ENTROPY = b"Couldn't start secure setup. Try again.";
    NO_IDENTITY = b"Couldn't finish setup on this Newt. Try again.";
    POWER_CANCEL = b"This Newt went to sleep. Try pairing again.";
    CONNECTED = b"Your Newts are connected. To sync, choose Sync in the reading menu.";
    SETTING_UP = b"Setting up Sync...";
    DETAILS_RESTORED = b"Newt details restored.";
    DETAILS_NOT_RESTORED = b"Newt details couldn't be restored.";
    FORGOTTEN = b"Sync forgotten. Your places stay on this Newt.";
    FORGET_UNCONFIRMED = b"Forget couldn't be confirmed. Try again before setting up Sync.";
    FIRST_FILE_LEFT = b"Sync is on. You can remove the used Sync file from the card.";
    MAIN_READY = b"Sync is on. This is your main Newt. Only it can add or remove Newts. To sync, choose Sync in the reading menu.";
    MAIN_READY_NO_STATS = b"Sync is on. Only this main Newt can add or remove Newts. Stats couldn't be confirmed. Choose Sync in the reading menu.";
    FORGET_FIRST = b"Forget Sync on this Newt before setting up again.";
    OFFICIAL_UNVERIFIED = b"Couldn't verify Newt Hub. Check for a Newt update or try again later.";
    HUB_UNAVAILABLE = b"Newt Hub isn't available right now. Try again later.";
    TOO_MANY_TRIES = b"Too many tries. Wait a moment and try again.";
    HUB_TIMED_OUT = b"Connection to Newt Hub timed out. Try again.";
    NO_CONNECTION = b"Couldn't connect to Newt Hub. Check your Wi-Fi and try again.";
    INSECURE = b"Couldn't verify a secure connection to Newt Hub.";

    ABANDONED = b"Couldn't complete pairing. Try again.";
    CANCELLED = b"Pairing cancelled.";
    EXPIRED = b"Pairing timed out. Start again from your main Newt.";
    PEER_ENDED = b"Pairing ended on the other Newt. Try again.";
    ADD_UNCONFIRMED = b"The other Newt may have been added. Choose Add another Newt to try again.";
    SET_UP_MAIN_FIRST = b"Set up Sync on your main Newt first.";

    CODE_UNAVAILABLE = b"Code unavailable. Check it or get a new code.";
    JOIN_FILE_LEFT = b"Added. You can remove the used Sync file from the card.";

    WRONG_HUB_STAGED = b"Couldn't verify Newt Hub. The other Newt may have been added.";
    MAIN_ADDS = b"Only your main Newt can add Newts.";
    CONNECTED_NO_STATS = b"Your Newts are connected. Stats couldn't be confirmed. Choose Sync in the reading menu.";
    CHECK_ADDED = b"Check Sync on the Newt you were adding.";
    CHECK_ADDED_NO_STATS = b"Check Sync on the Newt you were adding. Stats couldn't be confirmed. Choose Sync in the reading menu.";

    CLEANED = b"Check Sync on your Newts.";
    REMOVE_BLOCK = b"Finish removing the Newt before adding one.";
    UPGRADE_BLOCK = b"Finish upgrading Sync before adding a Newt.";
    CHECKING_REMOVAL = b"Checking previous removal...";

    UPGRADE_UNCONFIRMED = b"Upgrade couldn't be confirmed. Choose Upgrade Sync security again to finish.";
    UPGRADE_STOPPED = b"Upgrade stopped early. Choose Upgrade Sync security again if needed.";
    UPGRADE_CANCELLED = b"Sync was not upgraded.";
    UPGRADE_IN_PROGRESS = b"Sync upgrade is still in progress. Choose Upgrade Sync security again to finish.";
    UPGRADE_ROSTER_CHANGED = b"The list of Newts changed. Sync, then try again.";
    UPGRADE_REFUSED = b"Upgrade couldn't start. Nothing changed.";
    REMOVE_PENDING = b"A Newt removal is still pending. Choose Remove a Newt to finish.";
    REMOVE_OTHERS = b"Remove other Newts first, then upgrade Sync and add them again.";
    WRONG_CODE = b"Wrong Recovery Backup code. Nothing changed.";
    ALREADY_UPGRADED = b"Sync is already upgraded.";
    UPGRADED = b"Sync security upgraded. Your reading places are now protected.";
    UPGRADE_PREPARING = b"Preparing Sync upgrade...";
    UPGRADE_STAGING = b"Upgrading places on Newt Hub...";
    UPGRADE_FINISHING = b"Finishing Sync upgrade...";
    UPGRADE_ADD_PENDING = b"Finish adding your Newt before upgrading Sync.";
    MAIN_UPGRADES_SYNC_FIRST = b"Only your main Newt can upgrade Sync. Sync first.";
    UPGRADE_NEEDS_SYNC = b"Turn on Sync before upgrading.";
    MAIN_UPGRADES = b"Only your main Newt can upgrade Sync.";

    REMOVAL_UNCONFIRMED = b"Removal couldn't be confirmed. Choose Remove a Newt again to finish.";
    REMOVAL_STOPPED = b"Removal stopped early. Choose Remove a Newt again if needed.";
    REMOVAL_PENDING = b"Previous removal is still pending. Choose Remove a Newt again to finish.";
    REMOVAL_ROSTER_CHANGED = b"The list of Newts changed. Sync to update it.";
    REMOVAL_REFUSED = b"Removal couldn't start. The other Newt's access didn't change.";
    UPGRADE_PENDING = b"Sync upgrade is in progress. Choose Upgrade Sync security to finish.";
    REMOVED = b"Newt removed.";
    REMOVAL_CANCELLED = b"No Newt removed.";
    REMOVAL_PREPARING = b"Preparing to remove the Newt...";
    REMOVAL_STAGING = b"Updating places on Newt Hub...";
    REMOVAL_FINISHING = b"Finishing removal...";
    REMOVAL_ADD_PENDING = b"Finish adding your Newt before removing one.";
    MAIN_REMOVES = b"Only your main Newt can remove Newts. Sync first.";
    REMOVAL_NEEDS_SYNC = b"Turn on Sync before removing a Newt.";
    REMOVED_NO_STATS = b"Newt removed. Stats couldn't be confirmed. Choose Sync in the reading menu.";
    NONE_PAIRED = b"No other Newts are paired.";
    SAME_TAG = b"Two Newts have the same tag, so it isn't safe to pick one. Removal is unavailable.";

    HUB_FULL = b"Newt Hub is currently at capacity. Check back soon.";
    HUB_CLOSED = b"Newt Hub isn't accepting new readers right now.";
}
