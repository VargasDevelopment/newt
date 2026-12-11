// SPDX-License-Identifier: MIT
use super::*;
use newt_core::{
    update_card::slot_installer::install_changed_nothing,
    update_manifest::{UpdateKind, UpdateManifest, parse_update_manifest},
};
use salamander_device::{CURRENT, Target};

#[test]
fn device_marks_keep_other_devices_out_of_the_installer() {
    let (active, own_chip, other_chip, own_mark, other_mark, foreign) =
        if std::env::var("NEWT_SLOT_TARGET").as_deref() == Ok("a4") {
            (Target::A4, 9u16, 5u16, b"NEWT-A4-APP\0", b"NEWT-X3-APP\0", Target::X3)
        } else {
            (Target::X3, 5u16, 9u16, b"NEWT-X3-APP\0", b"NEWT-A4-APP\0", Target::A4)
        };
    assert_eq!(CURRENT.target, active, "the compiled target");
    let original = &rows("official")[2];
    let manifest_wire = bytes(&original[3]);
    let mut newt = UpdateManifest::default();
    assert!(parse_update_manifest(Some(&manifest_wire), manifest_wire.len(), &mut newt));

    let mut mismatches = Mismatches::default();
    for (case, chip, mark, format, expected) in [
        ("running target", own_chip, own_mark, 1, SlotImage::Newt),
        ("foreign target", other_chip, other_mark, 1, SlotImage::WrongDevice(foreign)),
        // Even if two devices share a chip, the mark must stop all writes.
        ("foreign mark, matching chip", own_chip, other_mark, 1, SlotImage::WrongDevice(foreign)),
        ("foreign mark, unknown format", own_chip, other_mark, 2, SlotImage::WrongDevice(foreign)),
    ] {
        let mut data = bytes(&original[2]);
        data[12..14].copy_from_slice(&chip.to_le_bytes());
        data[288..300].copy_from_slice(mark);
        data[300] = format;
        let checksum_at = data.len() - 33;
        data[checksum_at] = data[32..544].iter().fold(0xef, |sum, byte| sum ^ byte);
        let embedded_digest = sha256(&data[..checksum_at + 1]);
        data[checksum_at + 1..].copy_from_slice(&embedded_digest);
        newt.sha256 = sha256(&data);
        let (mut card, offer) = card_offer(&data);
        mismatches.check(case, "slot classification", classify_slot(data[..512].try_into().unwrap()), expected);
        mismatches.check(case, "card classification", offer.image, expected);
        mismatches.check(case, "unavailable as other firmware", offer.readable, false);
        let wrong = InstallIssue::WrongDevice(foreign);
        assert!(install_changed_nothing(wrong));
        for manifest in [newt, offer.manifest] {
            let result = if expected == SlotImage::Newt {
                if manifest.kind == UpdateKind::Newt { InstallIssue::None } else { InstallIssue::Identity }
            } else { wrong };
            let running = OtaRecord { seq: 1, label: [255; 20], state: STATE_VALID, crc: ota_seq_crc(1) };
            let old = vec![0xff; 2 * SECTOR_BYTES];
            let mut flash = Flash { slots: [old.clone(), old.clone()], ota: Otadata([running, ERASED_RECORD]),
                total: 0, erases: 0 };
            let issue = SlotInstaller::new(&mut flash, &mut card, &mut Sha256::default(),
                &mut [0; SECTOR_BYTES], &mut [0; SECTOR_BYTES])
                .install(&manifest, Some(c"0.4.0"), InstallConsent { confirmed: true, ..InstallConsent::default() });
            mismatches.check(case, "install result", issue, result);
            if result == InstallIssue::None {
                mismatches.check(case, "installed image", flash.slots[1][..data.len()] == data, true);
            } else {
                mismatches.check(case, "no erase", flash.erases, 0);
                mismatches.check(case, "slots unchanged", flash.slots == [old.clone(), old], true);
                mismatches.check(case, "otadata unchanged", flash.ota.0, [running, ERASED_RECORD]);
            }
        }
    }
    mismatches.finish();
}
