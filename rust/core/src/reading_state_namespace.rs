// SPDX-License-Identifier: MIT

//! Durable storage namespace routing grammar.
//! Pure functions: no storage, allocation or I/O.
use crate::reading_stats_store::{CROSS_INK_NAMESPACE, LEDGER_NAMESPACE, STREAK_NAMESPACE};

/// Durable reading, clock, Sleep screen, last-seen build, saved Wi-Fi network,
/// Test builds and Holiday outfits names that route to SD. The retired Home name
/// stays recognized for compatibility; startup never opens or changes it.
const READING_STATE_NAMESPACES: [&str; 10] = [
    "newt_selected",
    "newt_resume",
    "newt_zone",
    "newt_clock",
    "newt_home",
    "newt_seen",
    "newt_net",
    "newt_sleep",
    "newt_builds",
    "newt_holiday",
];
/// CrossInk import's completion record; its global copy is CROSS_INK_NAMESPACE.
const IMPORT_NAMESPACE: &str = "newt_import";

/// Additional saved Wi-Fi networks (`newt_net1`..`newt_net7`, indices 1..=7).
pub const WIFI_EXTRA_NAMESPACES: [&str; 7] = [
    "newt_net1",
    "newt_net2",
    "newt_net3",
    "newt_net4",
    "newt_net5",
    "newt_net6",
    "newt_net7",
];
/// Disposable last-success Wi-Fi hint (`newt_net_hint`).
pub const WIFI_HINT_NAMESPACE: &str = "newt_net_hint";
/// Single source of truth for whether multi-network Wi-Fi routing and its
/// native SD safeguards are compiled in. When `false`, every guard constant-folds
/// out (`+0 B` on shipping images); when `true`, both routing and native guards
/// activate together even if `newt-core/multi-wifi` is enabled independently.
pub const MULTI_WIFI_ENABLED: bool = cfg!(feature = "multi-wifi");

/// Exact additional Wi-Fi SD namespaces: `newt_net1`..`newt_net7` and `newt_net_hint`.
/// Rejects near-matches (`newt_net0`, `newt_net8`, `newt_net_`, `newt_net10`, etc.).
pub fn wifi_extra_namespace(name: &str) -> bool {
    let bytes = name.as_bytes();
    name == WIFI_HINT_NAMESPACE
        || (bytes.len() == 9
            && bytes[..8] == *b"newt_net"
            && (b'1'..=b'7').contains(&bytes[8]))
}

/// Every `newt_net*` name belongs exclusively to SD-only Wi-Fi storage and must
/// never fall through to NVS even if malformed or unrecognized.
pub fn wifi_reserved_namespace(name: &str) -> bool {
    name.as_bytes().starts_with(b"newt_net")
}

/// `prefix` followed by exactly `digits` characters, each a digit or, if
/// `hex`, a lowercase a-f. Byte-wise like the original's C string scan.
pub fn numbered_namespace(name: &str, prefix: [u8; 2], digits: usize, hex: bool) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == digits + 2
        && bytes[..2] == prefix
        && bytes[2..]
            .iter()
            .all(|&b| b.is_ascii_digit() || (hex && (b'a'..=b'f').contains(&b)))
}

/// Reading statistics: the ledger, closed months `sm<yyyymm>`, per-book facts
/// `sb<13 hex>`, titles `st`, days `sd`/`se<13 hex>`, the streak cache and the
/// CrossInk import (`newt_stats_ci`, `newt_import`, `ci<13 hex>`) and the
/// CrossPoint import (`newt_stats_cp`).
pub fn stats_namespace(name: &str) -> bool {
    #[cfg(feature = "hub")]
    if name == crate::reading_stats_sync::lineage::NAMESPACE {
        return true;
    }
    name == LEDGER_NAMESPACE
        || name == STREAK_NAMESPACE
        || numbered_namespace(name, *b"sm", 6, false)
        || numbered_namespace(name, *b"sb", 13, true)
        || numbered_namespace(name, *b"st", 13, true)
        || numbered_namespace(name, *b"sd", 13, true)
        || numbered_namespace(name, *b"se", 13, true)
        || name == CROSS_INK_NAMESPACE
        || name == IMPORT_NAMESPACE
        || numbered_namespace(name, *b"ci", 13, true)
        || name == crate::crosspoint_import::NAMESPACE
}

/// Acknowledgements are SD-only and belong to one legacy restoration.
pub fn restoration_ack_namespace(name: &str) -> bool {
    numbered_namespace(name, *b"na", 28, true)
}

/// Every namespace the SD reading-state store owns once attached.
pub fn reading_state_namespace(name: &str) -> bool {
    if MULTI_WIFI_ENABLED && wifi_extra_namespace(name) {
        return true;
    }
    READING_STATE_NAMESPACES.contains(&name)
        || numbered_namespace(name, *b"nb", 13, true)
        || restoration_ack_namespace(name)
        || stats_namespace(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_extra_namespaces_match_exact_slots_and_hint_only() {
        for name in WIFI_EXTRA_NAMESPACES {
            assert!(wifi_extra_namespace(name), "{name}");
            assert!(wifi_reserved_namespace(name), "{name}");
            assert_eq!(reading_state_namespace(name), cfg!(feature = "multi-wifi"), "{name}");
            assert!(!stats_namespace(name), "{name}");
        }
        assert!(wifi_extra_namespace(WIFI_HINT_NAMESPACE));
        assert!(wifi_reserved_namespace(WIFI_HINT_NAMESPACE));
        assert_eq!(
            reading_state_namespace(WIFI_HINT_NAMESPACE),
            cfg!(feature = "multi-wifi")
        );
        assert!(!stats_namespace(WIFI_HINT_NAMESPACE));
        // Index 0 stays always-on in READING_STATE_NAMESPACES, not in wifi_extra_namespace.
        assert!(!wifi_extra_namespace("newt_net"));
        assert!(wifi_reserved_namespace("newt_net"));
        assert!(reading_state_namespace("newt_net"));
        // Near-matches are reserved against NVS fallthrough but rejected as SD Wi-Fi names.
        for near in [
            "newt_net0",
            "newt_net8",
            "newt_net9",
            "newt_net_",
            "newt_net10",
            "newt_net_hint2",
            "newt_net_extra",
            "newt_netA",
        ] {
            assert!(!wifi_extra_namespace(near), "{near}");
            assert!(wifi_reserved_namespace(near), "{near}");
            assert!(!reading_state_namespace(near), "{near}");
        }
        // Unrelated NVS namespaces are neither extra Wi-Fi nor reserved newt_net*.
        for other in ["newt_wifi", "newt_prefs", "newt_reader", "newt_ne"] {
            assert!(!wifi_extra_namespace(other), "{other}");
            assert!(!wifi_reserved_namespace(other), "{other}");
        }
    }

    #[test]
    fn lineage_only_routes_with_hub() {
        let name = "newt_stats_sy";
        assert_eq!(stats_namespace(name), cfg!(feature = "hub"), "Stats lineage gate");
        assert_eq!(reading_state_namespace(name), cfg!(feature = "hub"));
        assert!(!stats_namespace("sy0123456789abc"));
    }

    #[test]
    fn grammar_matches_the_pinned_routing_table() {
        for fixed in READING_STATE_NAMESPACES {
            assert!(reading_state_namespace(fixed) && !stats_namespace(fixed));
        }
        for name in [
            "nb0123456789abc",
            "sb0123456789abc",
            "ci0000000000000",
            "sm202611",
            "newt_import",
        ] {
            assert!(reading_state_namespace(name), "{name}");
        }
        for name in [
            "sb0123456789abc",
            "st0123456789abc",
            "sd0123456789abc",
            "se0123456789abc",
            "newt_stats_sk",
        ] {
            assert!(stats_namespace(name), "{name}");
        }
        // Uppercase hex, short/long digit runs, hex months and NVS-only names stay out.
        for name in [
            "nb0123456789ABC",
            "nb0123456789ab",
            "nb0123456789abcd",
            "sm20261a",
            "newt_reader",
            "",
        ] {
            assert!(!reading_state_namespace(name), "{name}");
        }
    }

    #[test]
    fn restoration_acknowledgements_route_to_state_without_joining_statistics() {
        let name = "na0123456789abcdef0123456789ab";
        assert!(reading_state_namespace(name) && !stats_namespace(name));
        assert!(!reading_state_namespace("na0123456789abc"));
    }
}
