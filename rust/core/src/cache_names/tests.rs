extern crate std;
use super::{identity::*, namespace::*, segment::*, short_name::*};
use std::{format, vec::Vec};
#[test]
fn literal_identity_and_forms() {
    let mut key = [0; 13];
    make(&[0; 32], 2, &mut key);
    assert_eq!(&key[..12], b"AAAAAAAC.NCI");
    assert_eq!(key[12], 0);
    assert!(matches(&key[..12]));
    assert!(!matches(b"AAAAAAAC.CBK"));
    assert!(!matches(b"AAAAAAAC.nci"));
    // All three slots for the same book always have distinct 8.3 stems.
    let mut s0 = [0; 13];
    let mut s1 = [0; 13];
    let mut s2 = [0; 13];
    make(&[0x5a; 32], 0, &mut s0);
    make(&[0x5a; 32], 1, &mut s1);
    make(&[0x5a; 32], 2, &mut s2);
    assert_ne!(s0, s1);
    assert_ne!(s1, s2);
    assert_ne!(s0, s2);

    // Legacy pre-P2b chapter identity names use base32hex ([0-9a-v], ending in 0/g).
    let route = "0".repeat(64);
    let legacy_ci = format!("{route}-c2-{}g.ntci", "v".repeat(51));
    let parsed_ci = PageName::parse(Some(legacy_ci.as_bytes()));
    assert_eq!((parsed_ci.kind, parsed_ci.form, parsed_ci.legacy), (Kind::Identity, Form::Canonical, true));
    let parsed_ci_bak = PageName::parse(Some(format!("{legacy_ci}.bak").as_bytes()));
    assert_eq!((parsed_ci_bak.kind, parsed_ci_bak.form, parsed_ci_bak.legacy), (Kind::Identity, Form::Backup, true));

    // Legacy long-named Pages files parse with legacy = true for upgrade census sweeps.
    let page = format!("{route}-{route}.fibp");
    for (tail, form) in [
        ("", Form::Canonical),
        (".bak", Form::Backup),
        (".0123abcd.tmp", Form::Temporary),
    ] {
        let p = PageName::parse(Some(format!("{page}{tail}").as_bytes()));
        assert_eq!((p.kind, p.form, p.legacy), (Kind::Page, form, true));
    }
    // New 8.3 Pages/Meta/Imported names parse with legacy = false and exact forms.
    for (name, kind, form) in [
        (b"AAAAAAAA.FBP".as_slice(), Kind::Page, Form::Canonical),
        (b"AAAAAAAA.FBK", Kind::Page, Form::Backup),
        (b"AAAAAAAA.FTM", Kind::Page, Form::Temporary),
        (b"AAAAAAAA.IDX", Kind::Index, Form::Canonical),
        (b"AAAAAAAA.BAK", Kind::Index, Form::Backup),
        (b"AAAAAAAA.TMP", Kind::Index, Form::Temporary),
        (b"AAAAAAAA.WRK", Kind::Index, Form::Temporary),
        (b"AAAAAAAA.NPE", Kind::Progress, Form::Canonical),
        (b"AAAAAAAA.PBK", Kind::Progress, Form::Backup),
        (b"AAAAAAAA.PTM", Kind::Progress, Form::Temporary),
        (b"AAAAAAAA.NSM", Kind::Semantic, Form::Canonical),
        (b"AAAAAAAA.SBK", Kind::Semantic, Form::Backup),
        (b"AAAAAAAA.STM", Kind::Semantic, Form::Temporary),
        (b"AAAAAAAA.NCI", Kind::Identity, Form::Canonical),
        (b"AAAAAAAA.CBK", Kind::Identity, Form::Backup),
        (b"AAAAAAAA.CTM", Kind::Identity, Form::Temporary),
        (b"AAAAAAAA.RCP", Kind::Receipt, Form::Canonical),
        (b"AAAAAAAA.RBK", Kind::Receipt, Form::Backup),
        (b"AAAAAAAA.RTM", Kind::Receipt, Form::Temporary),
        (b"AAAAAAAA.SHN", Kind::SourceHints, Form::Canonical),
        (b"AAAAAAAA.HBK", Kind::SourceHints, Form::Backup),
        (b"AAAAAAAA.HTM", Kind::SourceHints, Form::Temporary),
    ] {
        let p = PageName::parse(Some(name));
        assert_eq!((p.kind, p.form, p.legacy), (kind, form, false));
    }
    // Legacy Imported long names parse with legacy = true for idle sweep.
    for (suffix, kind) in [("receipt", Kind::Receipt), ("source-hints", Kind::SourceHints)] {
        for (tail, form) in [("", Form::Canonical), (".bak", Form::Backup), (".0123abcd.tmp", Form::Temporary)] {
            let full = format!("{route}.{suffix}{tail}");
            let p = PageName::parse(Some(full.as_bytes()));
            assert_eq!((p.kind, p.form, p.legacy), (kind, form, true));
        }
    }
    assert_eq!(PageName::parse(Some(b"bad.bak")), PageName::default());
    let p = PageName::parse(Some(format!("{route}-unknown.bak").as_bytes()));
    assert_eq!(
        (p.kind, p.form, p.legacy),
        (Kind::Unknown, Form::Backup, false)
    );
    assert_eq!(cache_folder(Some(b"AAAAAAAA.FBP\0ignored")), None);
    assert_eq!(cache_folder(Some(b"AAAAAAAA.IDX")), Some("Index"));
    assert_eq!(cache_folder(Some(b"AAAAAAAA.NSM")), Some("Meta"));
    assert_eq!(cache_folder(Some(b"AAAAAAAA.RCP")), Some("Imported"));
    assert_eq!(cache_folder(Some(page.as_bytes())), None);
}
#[test]
fn short_names_are_pure_uppercase_83_with_distinct_policy_and_slot_stems() {
    let digest = [0x42u8; 32];
    let sdk = [0x11u8; 20];
    let sm1 = ShortName::for_semantic(&digest, &sdk, 1, Form::Canonical);
    let sm2 = ShortName::for_semantic(&digest, &sdk, 2, Form::Canonical);
    assert_ne!(sm1, sm2, "policy 1 and policy 2 must produce distinct 8.3 stems");
    assert_eq!(sm1.folder(), "Meta");
    assert_eq!(sm1.with_form(Form::Backup).as_bytes()[9..], *b"SBK");
    assert_eq!(sm1.with_form(Form::Temporary).as_bytes()[9..], *b"STM");

    let rcp = ShortName::for_imported(&digest, ShortKind::Receipt, Form::Canonical).unwrap();
    let shn = ShortName::for_imported(&digest, ShortKind::SourceHints, Form::Canonical).unwrap();
    assert_eq!(&rcp.as_bytes()[..8], &shn.as_bytes()[..8]);
    assert_ne!(rcp.with_form(Form::Backup), shn.with_form(Form::Backup));
    assert_ne!(rcp.with_form(Form::Temporary), shn.with_form(Form::Temporary));
    assert!(ShortName::for_imported(&digest, ShortKind::Page, Form::Canonical).is_none());
    assert!(ShortName::for_identity(&digest, SLOTS, Form::Canonical).is_none());

    // Malformed / lowercase / wrong-length names are always rejected.
    for bad in [
        b"aaaaaaaa.FBP".as_slice(),
        b"AAAAAAAA.fbp",
        b"AAAAAAA1.FBP",
        b"AAAAAAA8.FBP",
        b"AAAAAAA.FBP",
        b"AAAAAAAA.FBP.bak",
        b"AAAAAAAA.TXT",
    ] {
        assert_eq!(ShortName::parse(bad), None);
    }
}
#[test]
fn limits_and_wrapping() {
    assert_eq!(
        (
            PAGE_QUOTA,
            PAGE_CANDIDATE,
            PAGE_CREDIT_UNIT,
            PAGE_REQUIRED_UNITS
        ),
        (33554432, 4198464, 65536, 65)
    );
    assert_eq!(
        (
            PAGE_ENTRY_CAP,
            PAGE_ENTRY_RESERVE,
            PAGE_ENTRY_GRANT,
            PAGE_SEGMENT_BATCH
        ),
        (128, 8, 120, 4)
    );
    for (pages, count) in [
        (0, 0),
        (128, 0),
        (129, 2),
        (4096, 32),
        (4097, 33),
        (u32::MAX - 127, 33554431),
        (u32::MAX - 126, 0),
        (u32::MAX, 0),
    ] {
        assert_eq!(ChapterSegment::count(pages), count);
    }
    let s = ChapterSegment {
        index: u32::MAX,
        pages: 1,
        chars: 0,
    };
    assert_eq!((s.first(), s.file_pages()), (4294967168, 128));
    let mut n = u64::MAX;
    assert!(!add(&mut n, 1));
    assert_eq!(n, u64::MAX);
    assert!(add(&mut n, 0));
    let mut set = PageNameSet::default();
    assert!(!set.may_contain(b""));
    set.add(b"a\0b");
    assert!(set.may_contain(b"a\0b"));
    let need = PageCacheNeed::default();
    assert_eq!((need.files, need.short_chapter), (1, false));
}
#[test]
fn map_failure_outputs_and_bound_sha_inputs() {
    let mut name = [b'z'; 128];
    let before = name;
    let segment = ChapterSegment {
        index: 7,
        pages: 257,
        chars: u32::MAX,
    };
    let mut seen = Vec::new();
    assert!(!segment_name(segment, &mut name, &mut |input, digest| {
        seen.extend_from_slice(input);
        digest.fill(9);
        false
    }));
    assert_eq!(name, before);
    assert_eq!(&seen[..64], &[b'z'; 64]);
    assert_eq!(&seen[64..], &[7, 0, 0, 0, 1, 1, 0, 0, 255, 255, 255, 255]);
    let mut bytes = [165; 156];
    let mut calls = 0;
    assert_eq!(
        encode(&mut bytes, 3, 128, 100, &[], &mut |_, _| {
            calls += 1;
            false
        }),
        0
    );
    assert_eq!(bytes, [165; 156]);
    assert_eq!(calls, 0);
    assert_eq!(
        encode(&mut bytes, 3, 129, 100, &[0, 50], &mut |input, _| {
            assert_eq!(input.len(), 32);
            false
        }),
        0
    );
    assert_eq!(&bytes[..4], b"NTSM");
    assert_eq!(&bytes[32..], &[165; 124]);
    let mut out = SegmentAnchor { segment, start: 44 };
    let old = out;
    assert!(!find(&bytes[..36], 3, 0, &mut out, &mut |_, _| false));
    assert_eq!(out, old);
}

#[test]
fn legacy_grammar_preserves_malformed_names_and_matches_mixed_case() {
    let h64 = "0123456789abcdef".repeat(4);
    let h64_up = "0123456789ABCDEF".repeat(4);
    // Exact c36faeb4 base32hex output for digest [0xff; 32] (51 'v' + 'g') and mixed base32hex.
    let b32_ff = format!("{}g", "v".repeat(51));
    let b32_mixed = "0123456789abcdefghijklmnopqrstuvGHKMNOPQRSTUV0123450";
    assert_eq!(b32_mixed.len(), 52);
    let h40 = "cd".repeat(20);
    // Malformed lookalikes sharing a 64-hex prefix + known extension MUST stay Unknown.
    for bad in [
        format!("{h64}-personal.receipt"),
        format!("{h64}-note.source-hints"),
        format!("{h64}-short.fibp"),
        format!("{h64}-short.fibx"),
        format!("{h64}-pe-short.ntpe"),
        format!("{h64}-sm-short.ntsm"),
        format!("{h64}-c3-{b32_ff}.ntci"),
        format!("{h64}-c0-{b32_ff}00.ntci"),
        format!("{h64}-c0-{}g.ntci", "w".repeat(51)), // 'w' is outside base32hex [0-9a-v]
        format!("{h64}-c0-{}1.ntci", "v".repeat(51)), // last base32hex char must be 0 or g
        format!("{h64}-{h64}.fibp.zzzzzzzz.tmp"),
    ] {
        let p = PageName::parse(Some(bad.as_bytes()));
        assert_eq!((p.kind, p.legacy), (Kind::Unknown, false), "must reject malformed name: {bad}");
    }
    // Exact legacy grammars (including non-hex base32hex .ntci and mixed-case FAT names) MUST parse as legacy.
    for (good, kind, form) in [
        (format!("{h64_up}-{h64}.FIBP"), Kind::Page, Form::Canonical),
        (format!("{h64_up}-{h64}.FIBP.BAK"), Kind::Page, Form::Backup),
        (format!("{h64}-{h64_up}.FIBX.0123ABCD.TMP"), Kind::Index, Form::Temporary),
        (format!("{h64_up}-PE-{h64}.NTPE"), Kind::Progress, Form::Canonical),
        (format!("{h64_up}-SM-{h64}-{h40}-00000002.NTSM.BAK"), Kind::Semantic, Form::Backup),
        (format!("{h64}-c0-{b32_ff}.ntci"), Kind::Identity, Form::Canonical),
        (format!("{h64_up}-C2-{b32_mixed}.NTCI"), Kind::Identity, Form::Canonical),
        (format!("{h64_up}-C1-{}.NTCI.0123ABCD.TMP", b32_ff.to_ascii_uppercase()), Kind::Identity, Form::Temporary),
        (format!("{h64_up}.RECEIPT"), Kind::Receipt, Form::Canonical),
        (format!("{h64_up}.SOURCE-HINTS.0123ABCD.TMP"), Kind::SourceHints, Form::Temporary),
    ] {
        let p = PageName::parse(Some(good.as_bytes()));
        assert_eq!((p.kind, p.form, p.legacy), (kind, form, true), "must match mixed-case legacy: {good}");
    }
}
