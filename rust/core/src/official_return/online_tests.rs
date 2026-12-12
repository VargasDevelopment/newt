extern crate std;
use super::*;
use crate::update_online::*;
use salamander_device::{CURRENT, RELEASE_SOURCE, Target};
use std::{format, string::String, vec, vec::Vec};

struct Client { replies: Vec<Vec<u8>>, current: Vec<u8>, opened: Vec<String> }
struct Timer;
impl Clock for Timer { fn millis(&mut self) -> u32 { 0 } }
impl Http for Client {
    fn limit(&mut self, _: u32, _: &mut dyn Clock) {}
    fn open(&mut self, url: &CStr, head: &mut HttpHead, _: &mut [u8; URL_BYTES], _: &mut dyn Clock) -> bool {
        self.opened.push(url.to_str().unwrap().into());
        self.current = self.replies.remove(0);
        *head = HttpHead { status: 200, length: self.current.len() as i64, ..HttpHead::default() };
        true
    }
    fn read(&mut self, out: &mut [u8], _: &mut dyn Clock) -> i32 {
        let count = out.len().min(self.current.len()).min(137);
        out[..count].copy_from_slice(&self.current[..count]); self.current.drain(..count);
        count as i32
    }
    fn close(&mut self) {}
}
struct Digest;
impl Hash for Digest {
    fn start(&mut self) -> bool { true }
    fn update(&mut self, _: &[u8]) -> bool { true }
    fn finish(&mut self, out: &mut [u8; 32]) -> bool { out.fill(7); true }
}
struct Card { saved: bool, grant: Option<ReturnAuthorization>, regular: bool }
impl CardDownload for Card {
    fn begin(&mut self) -> bool { true }
    fn write(&mut self, _: &[u8]) -> bool { true }
    fn finish(&mut self, _: &[u8]) -> bool { self.regular = true; true }
    fn finish_return(&mut self, _: &[u8], grant: &ReturnAuthorization) -> bool {
        self.grant = Some(*grant); self.saved
    }
    fn abort(&mut self) { panic!("no download failure in this fixture"); }
}

#[test]
fn latest_feed_only_issues_an_older_return_after_verified_staging() {
    let own = CURRENT.target.identity().id;
    let other = match CURRENT.target { Target::X3 => Target::A4, Target::A4 => Target::X3 };
    let (fixed, legacy, stable_base, floor, too_old, pre, newer) = match CURRENT.target {
        Target::X3 => (c"0.5.1-dev.2611251500", c"0.5.1-dev.20261125.1", c"0.5.1", "0.5.0", "0.4.1", "0.5.1-alpha", "0.6.0"),
        Target::A4 => (c"0.15.1-dev.2611251500", c"0.15.1-dev.20261125.1", c"0.15.1", "0.15.0", "0.14.1", "0.15.1-alpha", "0.16.0"),
    };
    for (running, candidate, channel, saved, expected, granted, target_id) in [
        (fixed, floor, TestBuilds::Off, true, OnlineCheck::Ready, true, Some(own)),
        (fixed, floor, TestBuilds::Off, false, OnlineCheck::CheckAgain, true, Some(own)),
        (fixed, floor, TestBuilds::On, true, OnlineCheck::Latest, false, Some(own)),
        (legacy, floor, TestBuilds::Off, true, OnlineCheck::Ready, true, Some(own)),
        (legacy, floor, TestBuilds::Off, false, OnlineCheck::CheckAgain, true, Some(own)),
        (legacy, floor, TestBuilds::On, true, OnlineCheck::Latest, false, Some(own)),
        (stable_base, floor, TestBuilds::Off, true, OnlineCheck::Latest, false, Some(own)),
        (legacy, too_old, TestBuilds::Off, true, OnlineCheck::ReturnIncompatible, false, Some(own)),
        (legacy, pre, TestBuilds::Off, true, OnlineCheck::WrongFile, false, Some(own)),
        (legacy, newer, TestBuilds::Off, true, OnlineCheck::Ready, false, Some(own)),
        (stable_base, newer, TestBuilds::Off, true, OnlineCheck::Ready, false, Some(own)),
        // Online pointers must be strict format-2; format-1 is card-only.
        (stable_base, newer, TestBuilds::Off, true, OnlineCheck::WrongFile, false, None),
        (stable_base, newer, TestBuilds::Off, true, OnlineCheck::WrongDevice(Some(other)), false, Some(other.identity().id)),
        (stable_base, newer, TestBuilds::Off, true, OnlineCheck::WrongDevice(None), false, Some("future-reader")),
    ] {
        let source = crate::update_card::slot_installer::identity::newt_app_identity(running, Some(c"0123456789ab"));
        let prefix = target_id.map_or_else(|| "format=newt-update-1\nkind=newt\n".into(),
            |id| format!("format=newt-update-2\nkind=newt\ntarget={id}\n"));
        let manifest = format!("{prefix}version={candidate}\nbuild=0123456789ab\nsize=512\nsha256={}\n", "07".repeat(32));
        let mut client = Client { replies: vec![manifest.into_bytes(), vec![0; 512]], current: Vec::new(), opened: Vec::new() };
        let mut card = Card { saved, grant: None, regular: false };
        let mut work = OnlineWork { url: &mut [0; URL_BYTES], location: &mut [0; URL_BYTES],
            manifest: &mut [0; crate::update_manifest::MAX_BYTES],
            manifest_length: &mut 0, buffer: &mut [0; READ_BYTES] };
        let mut target = UpdateManifest::default();
        let result = fetch_online_update_with_http(&mut client, &mut card, &mut Digest, &mut Timer,
            &mut |_, _, _| (), &mut work, channel, Some(&source), &mut target);
        assert_eq!(result, expected, "{running:?} -> {candidate}");
        assert_eq!(card.grant.is_some(), granted);
        let downloads = expected == OnlineCheck::Ready || expected == OnlineCheck::CheckAgain;
        assert_eq!(client.opened.len(), if downloads { 2 } else { 1 });
        let mut expected_pointer = [0u8; URL_BYTES];
        assert!(format_pointer_url(&mut expected_pointer, CURRENT.target, channel));
        assert_eq!(client.opened[0], CStr::from_bytes_until_nul(&expected_pointer).unwrap().to_str().unwrap());
        if downloads {
            assert_eq!(client.opened[1], format!("{RELEASE_SOURCE}/download/v{candidate}/newt-{own}.bin"));
        }
        if let Some(grant) = card.grant {
            let cold = ReturnAuthorization::restore(&grant.receipt(), &source, &target, channel).unwrap();
            assert!(cold.matches(&source, &target, channel));
            assert!(!card.regular, "return uses the verified receipt path");
        }
    }
}
