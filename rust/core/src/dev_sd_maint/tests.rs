// SPDX-License-Identifier: MIT
use super::policy::*;
use super::*;

#[test]
fn sdls_allows_only_the_four_canonical_directories() {
    assert_eq!(validate_ls_dir("."), Ok(LsDir::RootEpub));
    assert_eq!(validate_ls_dir("Newt/State"), Ok(LsDir::State));
    assert_eq!(validate_ls_dir("Newt/Stats"), Ok(LsDir::Stats));
    assert_eq!(validate_ls_dir("Newt/Sync"), Ok(LsDir::Sync));
    for forbidden in [
        "Newt",
        "Newt/Books",
        "Newt/Cache",
        "Newt/State/sub",
        "newt/state",
        "NEWT/STATS",
        ".crosspoint",
    ] {
        assert_eq!(validate_ls_dir(forbidden), Err(PathError::Forbidden), "{forbidden}");
    }
    for invalid in [
        "",
        "..",
        "../Newt/State",
        "Newt/../Newt/State",
        "/Newt/State",
        "Newt/State/",
        "Newt\\State",
        "Newt/State.",
        "NEWT~1/State",
        "Newt/State\0",
        "Newt/State\n",
        "Newt/Staté",
        "NEWT.PUT",
        "NEWT.OLD",
        "NEWT.MRK",
    ] {
        assert_eq!(validate_ls_dir(invalid), Err(PathError::Invalid), "{invalid:?}");
    }
}

#[test]
fn root_sdls_filter_keeps_only_epub_names() {
    assert!(LsDir::RootEpub.entry_included(b"book.epub"));
    assert!(LsDir::RootEpub.entry_included(b"The Small Lantern.EPUB"));
    assert!(!LsDir::RootEpub.entry_included(b".epub"));
    assert!(!LsDir::RootEpub.entry_included(b"notes.txt"));
    assert!(!LsDir::RootEpub.entry_included(b"Newt"));
    assert!(!LsDir::RootEpub.entry_included(b"."));
    assert!(!LsDir::RootEpub.entry_included(b".."));
}

#[test]
fn sdget_enforces_allowlist_and_hard_secret_denylist() {
    for allowed in [
        "Newt/State/nb0123456789abc.nrs",
        "Newt/State/newt-hub.nhr",
        "Newt/State/newt-selected.nrs",
        "Newt/State/newt-clock.nrs",
        "Newt/Stats/newt-stats.nrs",
        "Newt/Stats/sm202611.nrs",
        "Newt/Stats/sy0123456789abc.bin",
    ] {
        let path = validate_get_path(allowed).expect(allowed);
        assert_eq!(
            cstr(&path).to_str().unwrap(),
            match allowed {
                "Newt/State/nb0123456789abc.nrs" => "/newt-sd/Newt/State/nb0123456789abc.nrs",
                "Newt/State/newt-hub.nhr" => "/newt-sd/Newt/State/newt-hub.nhr",
                "Newt/State/newt-selected.nrs" => "/newt-sd/Newt/State/newt-selected.nrs",
                "Newt/State/newt-clock.nrs" => "/newt-sd/Newt/State/newt-clock.nrs",
                "Newt/Stats/newt-stats.nrs" => "/newt-sd/Newt/Stats/newt-stats.nrs",
                "Newt/Stats/sm202611.nrs" => "/newt-sd/Newt/Stats/sm202611.nrs",
                _ => "/newt-sd/Newt/Stats/sy0123456789abc.bin",
            }
        );
    }
    for forbidden in [
        "Newt/State/newt-net.nrs",
        "Newt/State/NEWT-NET.NRS",
        "Newt/State/Newt-Net.Nrs",
        "Newt/State/newt-net.nrs.1.bad",
        "Newt/State/NEWT-NET.NRS.2.BAD",
        "Newt/State/newt-net.nrs.tmp",
        "Newt/Stats/newt-net.nrs",
        "Newt/Sync/newt-sync.txt",
        "Newt/Sync/invite.bin",
        "book.epub",
        "The Small Lantern.EPUB",
        "Newt/State/book.epub",
        "Newt/Stats/book.EPUB",
        "Newt/Books/book.epub",
        "Newt/State/sub/file.nrs",
        "Newt/Stats/sub/sm202611.nrs",
        "newt/state/newt-hub.nhr",
        "Newt/Apps/pocket-pause.newt",
    ] {
        assert_eq!(validate_get_path(forbidden), Err(PathError::Forbidden), "{forbidden}");
    }
    for invalid in [
        "",
        "../Newt/State/newt-selected.nrs",
        "Newt/State/../State/newt-selected.nrs",
        "/Newt/State/newt-selected.nrs",
        "Newt/State\\newt-selected.nrs",
        "Newt/State/newt-net.nrs.",
        "Newt/State/newt-net.nrs ",
        "Newt/State/NEWT-N~1.NRS",
        "Newt/State/NEWT.PUT",
        "Newt/State/NEWT.OLD",
        "Newt/State/NEWT.MRK",
        "Newt/State/CON.nrs",
        "Newt/State/a\0b.nrs",
        "Newt/State/a\nb.nrs",
        "Newt/State/caf\u{e9}.nrs",
    ] {
        assert_eq!(validate_get_path(invalid), Err(PathError::Invalid), "{invalid:?}");
    }
}

#[test]
fn sdrm_enforces_narrow_allowlist_and_never_deletes_device_settings() {
    for allowed in [
        "Newt/State/nb0123456789abc.nrs",
        "Newt/State/nbabcdef0123456.nrs",
        "Newt/State/newt-hub.nhr",
        "Newt/State/newt-hub.nhc",
        "Newt/State/newt-hub.nhe",
        "Newt/State/newt-hub.nhj",
        "Newt/State/newt-hub.nho",
        "Newt/State/newt-hub.nhp",
        "Newt/State/newt-hub.nhm",
        "Newt/State/newt-hub.nhs",
        "Newt/Stats/newt-stats.nrs",
        "Newt/Stats/newt-stats-sk.nrs",
        "Newt/Stats/newt-stats-ci.nrs",
        "Newt/Stats/newt-stats-sy.nrs",
        "Newt/Stats/newt-stats-cp.nrs",
        "Newt/Stats/newt-import.nrs",
        "Newt/Stats/sm202611.nrs",
        "Newt/Stats/sb0123456789abc.nrs",
        "Newt/Stats/st0123456789abc.nrs",
        "Newt/Stats/sd0123456789abc.nrs",
        "Newt/Stats/se0123456789abc.nrs",
        "Newt/Stats/ci0123456789abc.nrs",
        "Newt/Stats/sy0123456789abc.bin",
        "Newt/Sync/newt-sync.txt",
        "The Small Lantern.epub",
        "book.EPUB",
    ] {
        assert!(validate_rm_path(allowed).is_ok(), "{allowed}");
    }
    for forbidden in [
        "Newt/State/newt-net.nrs",
        "Newt/State/NEWT-NET.NRS",
        "Newt/State/newt-selected.nrs",
        "Newt/State/newt-zone.nrs",
        "Newt/State/newt-clock.nrs",
        "Newt/State/newt-sleep.nrs",
        "Newt/State/newt-resume.nrs",
        "Newt/State/newt-seen.nrs",
        "Newt/State/newt-builds.nrs",
        "Newt/State/newt-holiday.nrs",
        "Newt/State/nb0123456789ab.nrs",
        "Newt/State/nb0123456789abcd.nrs",
        "Newt/State/nb0123456789ABC.nrs",
        "Newt/State/nb0123456789abg.nrs",
        "Newt/State/newt-hub.epub",
        "Newt/State/sub/newt-hub.nhr",
        "Newt/Stats/other.nrs",
        "Newt/Stats/settings.nrs",
        "Newt/Stats/story.nrs",
        "Newt/Stats/system.bin",
        "Newt/Stats/newt-stats-extra.nrs",
        "Newt/Stats/sm.nrs",
        "Newt/Stats/sm12.nrs",
        "Newt/Stats/sm20261a.nrs",
        "Newt/Stats/sb0123456789ab.nrs",
        "Newt/Stats/sb0123456789abcd.nrs",
        "Newt/Stats/sy.bin",
        "Newt/Stats/sy0123456789ab.bin",
        "Newt/Stats/book.epub",
        "Newt/Stats/sub/sm202611.nrs",
        "Newt/Sync/sub/newt-sync.txt",
        "Newt/Books/book.epub",
        "sub/book.epub",
        "notes.txt",
        ".epub",
    ] {
        assert_eq!(validate_rm_path(forbidden), Err(PathError::Forbidden), "{forbidden}");
    }
    for invalid in [
        "",
        "../book.epub",
        "/book.epub",
        "a\\book.epub",
        "book..epub",
        "NEWT.PUT",
        "NEWT.OLD",
        "NEWT.MRK",
        "Newt/State/NEWT-N~1.NRS",
        "Newt/State/newt-net.nrs.",
        "caf\u{e9}.epub",
        "a\0.epub",
    ] {
        assert_eq!(validate_rm_path(invalid), Err(PathError::Invalid), "{invalid:?}");
    }
}

#[test]
fn hex_decoder_rejects_non_ascii_control_odd_and_overlong_inputs() {
    let mut buf = [0u8; MAX_REL_PATH_BYTES];
    assert_eq!(decode_rel_hex("2e", &mut buf), Some("."));
    assert_eq!(decode_rel_hex("4e6577742f5374617465", &mut buf), Some("Newt/State"));
    for bad in ["", "2", "zz", "610062", "610a62", "617f62", "c3a9", "ff"] {
        assert_eq!(decode_rel_hex(bad, &mut buf), None, "{bad}");
    }
}

#[test]
fn admission_enforces_home_ready_writes_and_no_physical_takeover() {
    let home = Facts {
        home: true,
        reader_open: false,
        opening: false,
    };
    let ok = AdmitFacts {
        writes_allowed: true,
        display_ready: true,
        physical_takeover: false,
        put: home,
    };
    assert_eq!(admit(ok), Ok(()));
    assert_eq!(admit(AdmitFacts { writes_allowed: false, ..ok }), Err(Busy::NotHome));
    assert_eq!(admit(AdmitFacts { display_ready: false, ..ok }), Err(Busy::NotHome));
    assert_eq!(admit(AdmitFacts { physical_takeover: true, ..ok }), Err(Busy::NotHome));
    assert_eq!(
        admit(AdmitFacts {
            put: Facts { reader_open: true, ..home },
            ..ok
        }),
        Err(Busy::Reading)
    );
    assert_eq!(
        admit(AdmitFacts {
            put: Facts { opening: true, ..home },
            ..ok
        }),
        Err(Busy::Opening)
    );
    assert_eq!(
        admit(AdmitFacts {
            put: Facts { home: false, ..home },
            ..ok
        }),
        Err(Busy::NotHome)
    );
}
