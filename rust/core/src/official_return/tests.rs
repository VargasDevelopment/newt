extern crate std;
use super::*;
use crate::update_card::slot_installer::identity::newt_app_identity;
use salamander_device::{CURRENT, Target};

fn fixtures() -> (&'static CStr, &'static CStr, &'static [u8], &'static [u8], &'static [u8], &'static [u8]) {
    match CURRENT.target {
        Target::X3 => (c"0.5.1-dev.2611251500", c"0.5.1-dev.20261125.1", b"0.5.0", b"0.4.1", b"0.5.1", b"0.6.0"),
        Target::A4 => (c"0.15.1-dev.2611251500", c"0.15.1-dev.20261125.1", b"0.15.0", b"0.14.1", b"0.15.1", b"0.16.0"),
    }
}

fn source() -> NewtAppIdentity { newt_app_identity(fixtures().1, Some(c"0123456789ab")) }
fn target() -> UpdateManifest {
    let floor = fixtures().2;
    let mut out = UpdateManifest { size: 4096, sha256: [7; 32], ..UpdateManifest::default() };
    out.version[..floor.len()].copy_from_slice(floor);
    out
}

#[test]
fn only_compatible_latest_official_on_the_off_channel_can_issue_a_return() {
    let (fixed_nightly, legacy_nightly, _, too_old, same_base, newer) = fixtures();
    let current = source(); let candidate = target();
    for running in [fixed_nightly, legacy_nightly] {
        let id = newt_app_identity(running, Some(c"0123456789ab"));
        let grant = ReturnAuthorization::from_check(&id, &candidate, TestBuilds::Off).unwrap();
        let restored = ReturnAuthorization::restore(&grant.receipt(), &id, &candidate, TestBuilds::Off).unwrap();
        assert!(restored.targets(running, &candidate));
        assert!(ReturnAuthorization::from_check(&id, &candidate, TestBuilds::On).is_err());
    }
    for version in [c"0.15.1", c"0.15.1-alpha", c"0.15.1-dev.invalid", c"0.15.1-dev.20261125.0",
        c"0.15.1-dev.0611251500", c"0.15.1-dev.261125150", c"0.15.1-dev.26112515001"] {
        assert!(ReturnAuthorization::from_check(&newt_app_identity(version, Some(c"0123456789ab")), &candidate, TestBuilds::Off).is_err());
    }
    for version in [too_old, b"0.5.0".as_slice(), legacy_nightly.to_bytes(), fixed_nightly.to_bytes(), same_base, newer] {
        if CURRENT.target == Target::X3 && version == b"0.5.0" { continue; }
        let mut wrong = candidate; wrong.version.fill(0); wrong.version[..version.len()].copy_from_slice(version);
        let expected = if version == too_old || (CURRENT.target == Target::A4 && version == b"0.5.0") {
            Err(ReturnIssue::Incompatible)
        } else {
            Err(ReturnIssue::CheckAgain)
        };
        assert_eq!(ReturnAuthorization::from_check(&current, &wrong, TestBuilds::Off).map(|_| ()), expected);
    }
}

#[test]
fn cold_restore_requires_the_complete_receipt_same_source_and_same_target() {
    let legacy_nightly = fixtures().1;
    // Only serialized bytes survive; reconstruct all transient owners afterwards.
    let bytes = { ReturnAuthorization::from_check(&source(), &target(), TestBuilds::Off).unwrap().receipt() };
    let restored = ReturnAuthorization::restore(&bytes, &source(), &target(), TestBuilds::Off).unwrap();
    assert!(restored.targets(legacy_nightly, &target()));
    assert!(restored.confirm().matches(&source(), &target()));
    for length in [0, RECEIPT_BYTES - 1] {
        assert!(ReturnAuthorization::restore(&bytes[..length], &source(), &target(), TestBuilds::Off).is_err());
    }
    for index in [0, 4, 8, 32, 48, 80] {
        let mut bad = bytes; bad[index] ^= 1;
        assert!(ReturnAuthorization::restore(&bad, &source(), &target(), TestBuilds::Off).is_err());
    }
    let foreign = newt_app_identity(legacy_nightly, Some(c"abcdef012345"));
    assert!(ReturnAuthorization::restore(&bytes, &foreign, &target(), TestBuilds::Off).is_err());
    let mut changed = target(); changed.sha256[0] ^= 1;
    assert!(ReturnAuthorization::restore(&bytes, &source(), &changed, TestBuilds::Off).is_err());
    assert!(ReturnAuthorization::restore(&bytes, &source(), &target(), TestBuilds::On).is_err());
}

#[test]
fn minimum_official_supports_the_expanded_preference_and_resume_words() {
    use crate::{preferences::{Preferences, ViewSettings, Orientation, TextSize},
        durable::Codec, sleep_intent::{SleepResumeCodec, SleepResumeIntent}, wire::get32};
    assert_eq!(minimum_for(Target::X3), c"0.5.0");
    assert_eq!(minimum_for(Target::A4), c"0.15.0");
    assert_eq!(MINIMUM, minimum_for(CURRENT.target));
    for (orientation, text_size, version, packed) in [
        (Orientation::Portrait, TextSize::Px30, 2, 0x500),
        (Orientation::LandscapeCw, TextSize::Px30, 3, 0x511),
        (Orientation::Portrait, TextSize::Px22, 4, 0x160500),
    ] {
        let settings = ViewSettings { orientation, text_size, slim_progress_bar: false, refresh_pages: 5, ..ViewSettings::default() };
        let record = Preferences { sequence: 42, settings }.encode().unwrap();
        assert_eq!(get32(&record, 4), version);
        assert_eq!(Preferences::decode(&record).unwrap().settings, settings);
        assert_eq!(settings.packed(), packed);
        let intent = SleepResumeIntent { book: 7, checkpoint: 9, settings: packed | 0xc };
        let mut bytes = [0; crate::sleep_intent::BYTES];
        assert!(SleepResumeCodec::encode(intent, 42, &mut bytes));
        assert_eq!(get32(&bytes, 4), 1, "same version, expanded payload semantics");
        assert_eq!(SleepResumeCodec::decode(&bytes), Some(intent));
    }
}
