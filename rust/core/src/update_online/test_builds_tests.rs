extern crate std;
use super::*;
use salamander_device::{CATALOG_ORIGIN, CURRENT, RELEASE_SOURCE, TARGETS, Target};
use std::{format, string::String, vec, vec::Vec};

fn pointer_url_string(target: Target, channel: TestBuilds) -> String {
    let mut url = [0xAA; URL_BYTES];
    assert!(format_pointer_url(&mut url, target, channel));
    CStr::from_bytes_until_nul(&url).unwrap().to_str().unwrap().into()
}

#[test]
fn pointer_urls_match_registry_origin_and_target_ids() {
    assert_eq!(pointer_url_string(CURRENT.target, TestBuilds::default()), pointer_url_string(CURRENT.target, TestBuilds::Off));
    assert_eq!(pointer_url_string(Target::X3, TestBuilds::Off), "https://readnewt.com/updates/1/xteink-x3/stable.manifest");
    assert_eq!(pointer_url_string(Target::X3, TestBuilds::On), "https://readnewt.com/updates/1/xteink-x3/test.manifest");
    assert_eq!(pointer_url_string(Target::A4, TestBuilds::Off), "https://readnewt.com/updates/1/eego-a4/stable.manifest");
    assert_eq!(pointer_url_string(Target::A4, TestBuilds::On), "https://readnewt.com/updates/1/eego-a4/test.manifest");
    for target in TARGETS {
        let id = target.identity().id;
        assert_eq!(pointer_url_string(target, TestBuilds::Off), format!("{CATALOG_ORIGIN}/updates/1/{id}/stable.manifest"));
        assert_eq!(pointer_url_string(target, TestBuilds::On), format!("{CATALOG_ORIGIN}/updates/1/{id}/test.manifest"));
    }
}

#[test]
fn image_urls_derive_deterministically_and_refuse_invalid_versions() {
    let mut url = [0xAA; URL_BYTES];
    for target in TARGETS {
        let id = target.identity().id;
        for version in [c"0.15.0", c"0.15.1-dev.2612112300", c"10.10.11-dev.2611251500"] {
            url.fill(0xAA);
            assert!(format_image_url(&mut url, version, target), "{id} {version:?}");
            let rendered = CStr::from_bytes_until_nul(&url).unwrap().to_str().unwrap();
            assert_eq!(rendered, format!("{RELEASE_SOURCE}/download/v{}/newt-{id}.bin", version.to_str().unwrap()));
        }
    }
    for bad in [
        c"",
        c"0.15.0/../evil",
        c"0.15.0?x=1",
        c"0.15.0#frag",
        c"0.15.0%2f",
        c"0.15.0 ",
        c"not-semver",
        c"100.10.11-dev.2611251500",
    ] {
        assert!(!format_image_url(&mut url, bad, CURRENT.target), "{bad:?}");
    }
}

struct ScriptReply {
    status: i32,
    length: Option<i64>,
    location: Option<&'static str>,
    body: Vec<u8>,
}
impl ScriptReply {
    fn of(status: i32, location: Option<&'static str>, body: Vec<u8>) -> Self {
        Self { status, length: None, location, body }
    }
}

struct ScriptHttp {
    replies: Vec<ScriptReply>,
    opened: Vec<String>,
    current: Vec<u8>,
    reads: usize,
    max_read_req: usize,
}
impl ScriptHttp {
    fn new(replies: Vec<ScriptReply>) -> Self {
        Self { replies, opened: Vec::new(), current: Vec::new(), reads: 0, max_read_req: 0 }
    }
}
struct FakeClock;
impl Clock for FakeClock { fn millis(&mut self) -> u32 { 0 } }
impl Http for ScriptHttp {
    fn limit(&mut self, _: u32, _: &mut dyn Clock) {}
    fn open(&mut self, url: &CStr, head: &mut HttpHead, location: &mut [u8; URL_BYTES], _: &mut dyn Clock) -> bool {
        self.opened.push(url.to_str().unwrap().into());
        if self.replies.is_empty() { return false; }
        let reply = self.replies.remove(0);
        if let Some(loc) = reply.location {
            let bytes = loc.as_bytes();
            location[..bytes.len()].copy_from_slice(bytes);
            location[bytes.len()] = 0;
        }
        let length = reply.length.unwrap_or(reply.body.len() as i64);
        self.current = reply.body;
        *head = HttpHead { status: reply.status, length, ..HttpHead::default() };
        true
    }
    fn read(&mut self, out: &mut [u8], _: &mut dyn Clock) -> i32 {
        self.reads += 1;
        self.max_read_req = self.max_read_req.max(out.len());
        let count = out.len().min(self.current.len()).min(113);
        out[..count].copy_from_slice(&self.current[..count]);
        self.current.drain(..count);
        count as i32
    }
    fn close(&mut self) {}
}

struct FixedHash;
impl Hash for FixedHash {
    fn start(&mut self) -> bool { true }
    fn update(&mut self, _: &[u8]) -> bool { true }
    fn finish(&mut self, out: &mut [u8; 32]) -> bool { out.fill(7); true }
}

struct RecordingCard {
    fail_writes: usize,
    begins: usize,
    aborts: usize,
    finished: bool,
}
impl RecordingCard {
    fn ok() -> Self { Self { fail_writes: 0, begins: 0, aborts: 0, finished: false } }
}
impl CardDownload for RecordingCard {
    fn begin(&mut self) -> bool { self.begins += 1; true }
    fn write(&mut self, _: &[u8]) -> bool {
        if self.fail_writes > 0 { self.fail_writes -= 1; return false; }
        true
    }
    fn finish(&mut self, _: &[u8]) -> bool { self.finished = true; true }
    fn finish_return(&mut self, _: &[u8], _: &crate::official_return::ReturnAuthorization) -> bool { true }
    fn abort(&mut self) { self.aborts += 1; }
}

fn manifest_bytes(target_line: Option<&str>, version: &str, size: u32) -> Vec<u8> {
    let prefix = target_line.map_or_else(
        || String::from("format=newt-update-1\nkind=newt\n"),
        |id| format!("format=newt-update-2\nkind=newt\ntarget={id}\n"),
    );
    format!("{prefix}version={version}\nbuild=0123456789ab\nsize={size}\nsha256={}\n", "07".repeat(32)).into_bytes()
}

fn run_check_http(replies: Vec<ScriptReply>, card: &mut RecordingCard, channel: TestBuilds, running: &CStr) -> (OnlineCheck, ScriptHttp) {
    let mut http = ScriptHttp::new(replies);
    let source = crate::update_card::slot_installer::identity::newt_app_identity(running, Some(c"0123456789ab"));
    let mut work = OnlineWork {
        url: &mut [0; URL_BYTES],
        location: &mut [0; URL_BYTES],
        manifest: &mut [0; crate::update_manifest::MAX_BYTES],
        manifest_length: &mut 0,
        buffer: &mut [0; READ_BYTES],
    };
    let mut parsed = UpdateManifest::default();
    let result = fetch_online_update_with_http(&mut http, card, &mut FixedHash, &mut FakeClock,
        &mut |_, _, _| (), &mut work, channel, Some(&source), &mut parsed);
    (result, http)
}

fn run_check(replies: Vec<ScriptReply>, card: &mut RecordingCard, channel: TestBuilds, running: &CStr) -> (OnlineCheck, Vec<String>) {
    let (result, http) = run_check_http(replies, card, channel, running);
    (result, http.opened)
}

#[test]
fn pointer_status_size_format_target_and_channel_rules_fail_closed() {
    let own = CURRENT.target.identity().id;
    let other_target = match CURRENT.target { Target::X3 => Target::A4, Target::A4 => Target::X3 };
    let other = other_target.identity().id;
    let running = c"0.15.0";
    let stable_url = pointer_url_string(CURRENT.target, TestBuilds::Off);
    let test_url = pointer_url_string(CURRENT.target, TestBuilds::On);

    // 404 -> NoRelease (even with a >512 B HTML error body); other non-200 -> Unreachable.
    for (status, length, expected) in [
        (404, Some(1024), OnlineCheck::NoRelease),
        (500, Some(1024), OnlineCheck::Unreachable),
        (403, None, OnlineCheck::Unreachable),
    ] {
        let mut card = RecordingCard::ok();
        let (result, http) = run_check_http(
            vec![ScriptReply { status, length, location: None, body: Vec::new() }],
            &mut card, TestBuilds::Off, running,
        );
        assert_eq!(result, expected);
        assert_eq!(http.opened, vec![stable_url.as_str()]);
        assert_eq!(http.reads, 0);
        assert_eq!(card.begins, 0);
    }

    // Declared Content-Length > 512 B on 200 -> WrongFile immediately without reading the body.
    let mut card = RecordingCard::ok();
    let (result, http) = run_check_http(
        vec![ScriptReply { status: 200, length: Some(crate::update_manifest::MAX_BYTES as i64 + 1), location: None, body: Vec::new() }],
        &mut card, TestBuilds::Off, running,
    );
    assert_eq!(result, OnlineCheck::WrongFile);
    assert_eq!(http.opened.len(), 1);
    assert_eq!(http.reads, 0);
    assert_eq!(card.begins, 0);

    // Unknown-length (chunked) pointer > 512 B -> WrongFile, and read requests never exceed MAX_BYTES + 1.
    let mut card = RecordingCard::ok();
    let (result, http) = run_check_http(
        vec![ScriptReply { status: 200, length: Some(-1), location: None, body: vec![b'a'; crate::update_manifest::MAX_BYTES + 1] }],
        &mut card, TestBuilds::Off, running,
    );
    assert_eq!(result, OnlineCheck::WrongFile);
    assert_eq!(http.opened.len(), 1);
    assert!(http.max_read_req <= crate::update_manifest::MAX_BYTES + 1);
    assert_eq!(card.begins, 0);

    // Format-1 pointer is refused on the online path even on X3, while card parsing still accepts it.
    let fmt1 = manifest_bytes(None, "0.16.0", 512);
    let mut card_manifest = UpdateManifest::default();
    assert!(parse_update_manifest(Some(&fmt1), fmt1.len(), &mut card_manifest));
    assert_eq!(card_manifest.target, crate::update_manifest::ManifestTarget::LegacyX3);
    let mut card = RecordingCard::ok();
    let (result, opened) = run_check(
        vec![ScriptReply::of(200, None, fmt1)],
        &mut card, TestBuilds::Off, running,
    );
    assert_eq!(result, OnlineCheck::WrongFile);
    assert_eq!(opened.len(), 1);
    assert_eq!(card.begins, 0);

    // Swapped target -> WrongDevice(Some(other)), unknown target -> WrongDevice(None), zero write.
    for (target_id, expected) in [(other, OnlineCheck::WrongDevice(Some(other_target))), ("future-reader", OnlineCheck::WrongDevice(None))] {
        let mut card = RecordingCard::ok();
        let (result, opened) = run_check(
            vec![ScriptReply::of(200, None, manifest_bytes(Some(target_id), "0.16.0", 512))],
            &mut card, TestBuilds::Off, running,
        );
        assert_eq!(result, expected);
        assert_eq!(opened.len(), 1);
        assert_eq!(card.begins, 0);
    }

    // Size below SLOT_HEAD_BYTES or above USABLE_SLOT_BYTES -> WrongFile.
    for bad_size in [SLOT_HEAD_BYTES - 1, USABLE_SLOT_BYTES + 1] {
        let mut card = RecordingCard::ok();
        let (result, opened) = run_check(
            vec![ScriptReply::of(200, None, manifest_bytes(Some(own), "0.16.0", bad_size))],
            &mut card, TestBuilds::Off, running,
        );
        assert_eq!(result, OnlineCheck::WrongFile);
        assert_eq!(opened.len(), 1);
        assert_eq!(card.begins, 0);
    }

    // Stale / rollback pointer on stable -> Latest.
    for stale in ["0.15.0", "0.14.1"] {
        let mut card = RecordingCard::ok();
        let (result, opened) = run_check(
            vec![ScriptReply::of(200, None, manifest_bytes(Some(own), stale, 512))],
            &mut card, TestBuilds::Off, running,
        );
        assert_eq!(result, OnlineCheck::Latest);
        assert_eq!(opened.len(), 1);
        assert_eq!(card.begins, 0);
    }

    // Pre-release on Off -> WrongFile; on On -> fetches test.manifest and derived .bin -> Ready.
    let nightly = "0.15.1-dev.2612112300";
    let mut card = RecordingCard::ok();
    let (result, opened) = run_check(
        vec![ScriptReply::of(200, None, manifest_bytes(Some(own), nightly, 512))],
        &mut card, TestBuilds::Off, running,
    );
    assert_eq!(result, OnlineCheck::WrongFile);
    assert_eq!(opened, vec![stable_url.as_str()]);
    assert_eq!(card.begins, 0);

    let mut card = RecordingCard::ok();
    let (result, opened) = run_check(
        vec![
            ScriptReply::of(200, None, manifest_bytes(Some(own), nightly, 512)),
            ScriptReply::of(200, None, vec![0; 512]),
        ],
        &mut card, TestBuilds::On, running,
    );
    assert_eq!(result, OnlineCheck::Ready);
    assert_eq!(opened, vec![
        test_url.as_str(),
        &format!("{RELEASE_SOURCE}/download/v{nightly}/newt-{own}.bin"),
    ]);
    assert!(card.finished);
}

#[test]
fn redirect_follower_enforces_https_and_retries_reset_canonical_image_url() {
    let own = CURRENT.target.identity().id;
    let version = "0.16.0";
    let stable_url = pointer_url_string(CURRENT.target, TestBuilds::Off);
    let canonical_image = format!("{RELEASE_SOURCE}/download/v{version}/newt-{own}.bin");
    let cdn = "https://objects.githubusercontent.com/artifact/newt.bin";

    // HTTP downgrade redirect on pointer is refused.
    let mut card = RecordingCard::ok();
    let (result, opened) = run_check(
        vec![ScriptReply::of(302, Some("http://readnewt.com/insecure"), Vec::new())],
        &mut card, TestBuilds::Off, c"0.15.0",
    );
    assert_eq!(result, OnlineCheck::Unreachable);
    assert_eq!(opened, vec![stable_url.as_str()]);
    assert_eq!(card.begins, 0);

    // Card write failure retries by re-formatting the canonical GitHub Releases URL (not stale CDN URL).
    let mut card = RecordingCard { fail_writes: 1, begins: 0, aborts: 0, finished: false };
    let (result, opened) = run_check(
        vec![
            ScriptReply::of(200, None, manifest_bytes(Some(own), version, 512)),
            ScriptReply::of(302, Some(cdn), Vec::new()),
            ScriptReply::of(200, None, vec![0; 512]),
            ScriptReply::of(302, Some(cdn), Vec::new()),
            ScriptReply::of(200, None, vec![0; 512]),
        ],
        &mut card, TestBuilds::Off, c"0.15.0",
    );
    assert_eq!(result, OnlineCheck::Ready);
    assert_eq!(card.aborts, 1);
    assert_eq!(card.begins, 2);
    assert!(card.finished);
    assert_eq!(opened, vec![
        stable_url.as_str(),
        canonical_image.as_str(),
        cdn,
        canonical_image.as_str(),
        cdn,
    ]);
}

#[test]
fn a_test_build_ranks_between_its_neighbours() {
    let order = |a: &CStr, b: &CStr| semver2_compare(Some(a), Some(b));
    let test = c"0.2.2-dev.20261123.1";
    assert_eq!(order(test, c"0.2.1"), 1);
    assert_eq!(order(test, c"0.2.2"), -1);
    assert_eq!(order(c"0.2.2-dev.20261123.2", test), 1);
    assert_eq!(order(c"0.2.2-dev.20261124.1", c"0.2.2-dev.20261123.9"), 1);
    // Numeric identifiers compare as numbers, not text.
    assert_eq!(order(c"0.2.2-dev.20261123.10", c"0.2.2-dev.20261123.9"), 1);
    // Fixed-width YYMMDDHHMM nightlies (semver2_compare is unchanged since v0.5.0)
    // outrank v0.5.0 and legacy dev.YYYYMMDD.N builds while staying below 0.5.1.
    let fixed = c"0.5.1-dev.2611251500";
    assert_eq!(order(fixed, c"0.5.0"), 1);
    assert_eq!(order(fixed, c"0.5.1-dev.20261125.9"), 1);
    assert_eq!(order(fixed, c"0.5.1-dev.20261125.17"), 1);
    assert_eq!(order(fixed, c"0.5.1"), -1);
    assert_eq!(order(c"0.5.1-dev.2611251501", fixed), 1);
    assert_eq!(order(c"0.5.1-dev.2611260000", c"0.5.1-dev.2611252359"), 1);
    assert_eq!(order(c"0.5.1-dev.2701010000", c"0.5.1-dev.2612312359"), 1);
}

#[test]
fn nightly_classification_accepts_fixed_width_and_legacy_forms() {
    use crate::update_manifest::semver2_is_nightly;
    for nightly in [c"0.5.1-dev.2611251500", c"10.10.11-dev.4212312359", c"0.5.1-dev.20261125.1", c"0.5.1-dev.20261125.17"] {
        assert!(semver2_is_nightly(Some(nightly)), "{nightly:?}");
    }
    for other in [c"0.5.1", c"0.5.1-alpha.0", c"0.5.1-dev.invalid", c"0.5.1-dev.0611251500",
        c"0.5.1-dev.261125150", c"0.5.1-dev.26112515001", c"0.5.1-dev.2611251500.1", c"0.5.1-dev.20261125.0"] {
        assert!(!semver2_is_nightly(Some(other)), "{other:?}");
    }
}

#[test]
fn a_test_build_version_fits_the_manifest() {
    // Manifest versions are at most 23 characters (installer, seen-build record).
    let manifest = |version: &str| format!(
        "format=newt-update-2\nkind=newt\ntarget={}\nversion={version}\nbuild=0123456789ab\nsize=4096\nsha256={}\n",
        CURRENT.target.identity().id, "0".repeat(64));
    let mut parsed = UpdateManifest::default();
    for version in ["0.2.2-dev.20261123.1", "1.20.30-dev.20261123.99", "0.5.1-dev.2611251500", "10.10.11-dev.2611251500"] {
        let text = manifest(version);
        assert!(parse_update_manifest(Some(text.as_bytes()), text.len(), &mut parsed), "{version}");
    }
    for bad in ["0.2.2-nightly.20261123.1", "100.10.11-dev.2611251500", "0.5.1-dev.0611251500"] {
        let text = manifest(bad);
        assert!(!parse_update_manifest(Some(text.as_bytes()), text.len(), &mut parsed), "{bad}");
    }
}
