// SPDX-License-Identifier: MIT
use super::*;
use newt_core::{
    update_card::{NEWT_MANIFEST, read_newt_offer, slot_installer::install_changed_nothing},
    update_manifest::{ManifestTarget, UpdateManifest, parse_update_manifest, write_update_manifest},
};
use salamander_device::{CURRENT, Target};

fn image_kind(image: SlotImage) -> &'static str {
    match image {
        SlotImage::Newt => "newt",
        SlotImage::Other => "other",
        SlotImage::WrongDevice(_) => "wrong-device",
        SlotImage::Empty | SlotImage::Invalid => "invalid",
    }
}

fn install_kind(issue: InstallIssue) -> &'static str {
    match issue {
        InstallIssue::None => "ok",
        InstallIssue::Identity => "identity",
        InstallIssue::Image => "image",
        InstallIssue::Consent => "consent",
        InstallIssue::WrongDevice(_) => "wrong-device",
        _ => "unexpected",
    }
}

fn check_install(mismatches: &mut Mismatches, case: &str, expected: &str, data: &[u8], manifest: &UpdateManifest, confirmed: bool) {
    let running = OtaRecord { seq: 1, label: [255; 20], state: STATE_VALID, crc: ota_seq_crc(1) };
    let old = vec![0xff; 2 * SECTOR_BYTES];
    let mut flash = Flash { slots: [old.clone(), old.clone()], ota: Otadata([running, ERASED_RECORD]),
        total: 0, erases: 0 };
    let mut card = Card { path: CARD_FILE, data: data.to_vec(), at: 0, listed: false };
    let issue = SlotInstaller::new(&mut flash, &mut card, &mut Sha256::default(),
        &mut [0; SECTOR_BYTES], &mut [0; SECTOR_BYTES])
        .install(manifest, Some(c"0.4.0"), InstallConsent { confirmed, ..InstallConsent::default() });
    mismatches.check(case, "install result", install_kind(issue), expected);
    if expected == "ok" {
        mismatches.check(case, "installed image", &flash.slots[1][..data.len()], data);
    } else {
        mismatches.check(case, "changed nothing status", install_changed_nothing(issue), true);
        mismatches.check(case, "no erase", flash.erases, 0);
        mismatches.check(case, "slots unchanged", flash.slots == [old.clone(), old], true);
        mismatches.check(case, "otadata unchanged", flash.ota.0, [running, ERASED_RECORD]);
    }
}

#[test]
fn device_marks_keep_other_devices_out_of_the_installer() {
    let active = CURRENT.target.identity().id;
    let mut mismatches = Mismatches::default();
    for row in rows("target-raw").iter().filter(|row| row[2] == active) {
        let (case, kind, expected, data) = (&row[1], row[3].as_str(), row[4].as_str(), bytes(&row[5]));
        let (_, offer) = card_offer(&data);
        mismatches.check(case, "slot classification", image_kind(classify_slot(data[..512].try_into().unwrap())), kind);
        mismatches.check(case, "card classification", image_kind(offer.image), kind);
        mismatches.check(case, "available as other firmware", offer.readable, kind == "other");
        if expected == "consent" {
            check_install(&mut mismatches, case, expected, &data, &offer.manifest, false);
            check_install(&mut mismatches, case, "ok", &data, &offer.manifest, true);
        } else {
            // Even a caller with consent cannot write a foreign Newt image.
            check_install(&mut mismatches, case, expected, &data, &offer.manifest, true);
        }
    }

    for row in rows("target-pair").iter().filter(|row| row[2] == active) {
        let (case, data, wire) = (&row[1], bytes(&row[6]), bytes(&row[7]));
        let mut file = Card { path: NEWT_MANIFEST, data: wire.clone(), at: 0, listed: false };
        let mut offer = UpdateOffer::default();
        read_newt_offer(&mut file, &mut [0; MAX_BYTES + 1], &mut offer);
        mismatches.check(case, "available as a Newt update", offer.readable, row[4] == "1");
        let mut manifest = UpdateManifest::default();
        assert!(parse_update_manifest(Some(&wire), wire.len(), &mut manifest), "{case}");
        let target = match row[3].as_str() {
            "-" => ManifestTarget::LegacyX3,
            id => ManifestTarget::Tagged(Target::from_id(id.as_bytes())),
        };
        mismatches.check(case, "manifest target", manifest.target, target);
        let mut encoded = String::new();
        if target.known().is_some() {
            assert!(write_update_manifest(&mut encoded, &manifest).is_ok(), "{case}");
            mismatches.check(case, "manifest bytes", encoded.as_bytes(), wire.as_slice());
        } else {
            assert!(write_update_manifest(&mut encoded, &manifest).is_err(), "{case}");
        }
        check_install(&mut mismatches, case, &row[5], &data, &manifest, true);
    }
    mismatches.finish();
}

#[test]
fn rejects_malformed_target_manifests() {
    for row in rows("target-invalid") {
        let wire = bytes(&row[2]);
        assert!(!parse_update_manifest(Some(&wire), wire.len(), &mut UpdateManifest::default()), "{}", row[1]);
    }
}
