// SPDX-License-Identifier: MIT
//! Frozen src/update_status_pages.cpp. Result text never implies a failed
//! acknowledgement left storage unchanged unless the actual Core issue does.
use super::*;
use crate::Buffer;
use crate::device_copy::*;
use core::fmt::Write;
use newt_system_ui::*;
use newt_ui_canvas::{Frame, UiCanvas};

pub(super) fn wrong_device_text(target: Option<salamander_device::Target>, line: &mut [u8]) {
    let mut out = Buffer::new(line);
    if let Some(target) = target {
        let _ = write!(out, "This update is for the {}. Nothing was installed.", target.identity().name);
    } else {
        let _ = out.write_str("This update is for another reader. Nothing was installed.");
    }
}

fn result_text(issue: InstallIssue, other: bool, line: &mut [u8]) -> &[u8] {
    match issue {
        InstallIssue::WrongDevice(target) => {
            wrong_device_text(target, line);
            return line;
        }
        InstallIssue::None => "Installed. Restarting…",
        InstallIssue::Unreadable => "Nothing was changed. The card could not be read.",
        InstallIssue::Size => if other { named_copy!(TOO_LARGE, DEVICE_SHORT_NAME) }
            else { "Nothing was changed. The file's size does not match its manifest." },
        InstallIssue::Digest => "Nothing was changed. The file does not match its manifest.",
        InstallIssue::Image => named_copy!(NOT_AN_APP, DEVICE_SHORT_NAME),
        InstallIssue::Identity => if other { "Nothing was changed. The file changed after Newt listed it." }
            else { "Nothing was changed. The file is not the version its manifest names." },
        InstallIssue::Older => "Nothing was changed. Newt's updater does not install older versions.",
        InstallIssue::CheckAgain => "Nothing was changed. Check again for the official release.",
        InstallIssue::Same => "Nothing was changed. This version is already installed.",
        InstallIssue::TargetUnreadable => "Nothing was changed. Newt could not read the other app slot.",
        InstallIssue::Unsettled => "Nothing was installed. Newt could not confirm which app starts next. After a restart, this Newt or the app in the other slot may start.",
        InstallIssue::Consent => "Nothing was changed.",
        InstallIssue::Write => "The install did not finish. This Newt still starts.",
        InstallIssue::Readback => "The installed copy did not match the file. This Newt still starts.",
        InstallIssue::Selection => if other { "The new firmware could not be selected. This Newt still starts." }
            else { "The new version could not be selected. This Newt still starts." },
        InstallIssue::Unconfirmed => if other { "Newt could not confirm the install. After a restart, Newt or the new firmware may start." }
            else { "Newt could not confirm the install. After a restart, either version may start." },
    }.as_bytes()
}
fn progress_bar(c: &mut UiCanvas<'_>, percent: u32) {
    let p = update_bar(percent);
    c.outline(p.left, p.top, p.width, p.height);
    if p.filled > 0 { c.rect(p.left, p.top, p.filled, p.height, true); }
    c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 116, Some(named_copy!(KEEP_POWERED, DEVICE_SHORT_NAME).as_bytes()), 21, PAGE_WIDTH, PAGE_BODY_TOP + 214);
}
#[cfg(feature = "multi-wifi")]
fn network_result<P, S>(view: &UpdateView<'_, P, S>) -> &'static [u8] {
    if view.committing { return if view.forgetting { b"Forgetting..." } else { b"Testing before saving..." }; }
    match view.commit {
        WifiCommit::Saved if !view.forgetting => b"Network saved. Wi-Fi is off again.",
        WifiCommit::Saved if view.manager.menu == Menu::ConfirmAll => b"All networks forgotten.",
        WifiCommit::Saved => b"Network forgotten.",
        WifiCommit::NotSaved if view.forgetting => b"Could not forget. Check the card and try again.",
        WifiCommit::NotSaved => b"Not saved. Check the card and try again.",
        WifiCommit::Unconfirmed => b"Change unconfirmed. Check the card and reopen Wi-Fi before trying again.",
    }
}
#[cfg(not(feature = "multi-wifi"))]
fn network_result<P, S>(view: &UpdateView<'_, P, S>) -> &'static [u8] {
    if view.committing { return if view.forgetting { b"Forgetting..." } else { b"Saving..." }; }
    match view.commit {
        WifiCommit::Saved => if view.forgetting { b"Network forgotten." } else { b"Network saved." },
        WifiCommit::NotSaved if !view.card_ready => INSERT_CARD.as_bytes(),
        WifiCommit::NotSaved => b"Not saved. Nothing was changed.",
        WifiCommit::Unconfirmed => named_copy!(WIFI_UNCONFIRMED, DEVICE_SHORT_NAME).as_bytes(),
    }
}
fn join_result(join: WifiJoin) -> &'static [u8] {
    match join {
        WifiJoin::Joining => b"Connecting...", WifiJoin::Connected => b"Connected. Wi-Fi is off again.",
        #[cfg(feature = "multi-wifi")]
        WifiJoin::WrongPassword => b"Wrong password. Go back and choose Change password for a saved network, or Add network to try again.",
        #[cfg(not(feature = "multi-wifi"))]
        WifiJoin::WrongPassword => b"Wrong password. Pick the network to type it again.",
        WifiJoin::NotFound => b"Network not found.", WifiJoin::NoAddress => b"Connected, but the router gave no address.",
        WifiJoin::TimedOut => b"No answer in time. Try again.", WifiJoin::Failed => b"Newt could not connect.",
    }
}
/// A call-stack view of only this page's existing fields. Join may keep the
/// password borrowed while its addressed callback paints these other fields.
pub struct OnlineStatus<'a> {
    pub online: OnlineCheck,
    pub percent: u8,
    pub running: &'a core::ffi::CStr,
    #[cfg(feature = "dev-usb")]
    pub card_failure: &'a CardFailure,
}
fn online_text<'a>(view: &OnlineStatus<'_>, network_saved: bool, line: &'a mut [u8; 96]) -> &'a [u8] {
    match view.online {
        OnlineCheck::Joining => "Connecting to Wi-Fi…".as_bytes(),
        OnlineCheck::Looking => "Checking for updates…".as_bytes(),
        OnlineCheck::Downloading => "Downloading…".as_bytes(),
        OnlineCheck::CheckAgain => b"Couldn't confirm the return on the card. Check again.",
        OnlineCheck::ReturnIncompatible => b"This official release is too old for your saved books and settings, so Newt can't return to it.",
        OnlineCheck::Ready => b"Downloaded to the card.",
        OnlineCheck::Latest => {
            let prefix = named_copy!(LATEST_RUNNING, DEVICE_SHORT_NAME).as_bytes();
            let mut used = 0;
            for part in [prefix, view.running.to_bytes(), b".".as_slice()] {
                let n = part.len().min(line.len() - 1 - used);
                line[used..used + n].copy_from_slice(&part[..n]); used += n;
            }
            line[used] = 0; line
        }
        OnlineCheck::NoNetwork => b"No Wi-Fi network is saved. Save one in Settings, Wi-Fi.",
        OnlineCheck::NoJoin if network_saved => b"Network saved. Newt couldn't connect. Open Settings, then Wi-Fi, then Test.",
        OnlineCheck::NoJoin => b"Newt couldn't connect. Open Settings, then Wi-Fi, then Test.",
        OnlineCheck::Unreachable if network_saved => b"Network saved. Newt couldn't check for updates. Try again later.",
        OnlineCheck::Unreachable => b"Newt couldn't check for updates. Try again later.",
        OnlineCheck::NoRelease if cfg!(feature = "a4") => b"No update is available to download.",
        OnlineCheck::NoRelease => b"GitHub has no Newt update to download.",
        OnlineCheck::WrongFile if cfg!(feature = "a4") => b"The update is not a valid Newt file. Nothing was installed.",
        OnlineCheck::WrongFile => b"The update on GitHub is not a valid Newt file. Nothing was installed.",
        OnlineCheck::WrongDevice(target) => { wrong_device_text(target, line); line }
        OnlineCheck::Interrupted => b"The download did not finish. Nothing was installed.",
        OnlineCheck::CardFailed => b"Newt could not save the update to the card. Nothing was installed.",
    }
}
#[cfg(feature = "dev-usb")]
pub fn card_step_line(failure: &CardFailure, line: &mut [u8; 64]) -> bool {
    let name = match failure.step {
        CardStep::None => return false, CardStep::MakeFolder => "make folder", CardStep::RemoveManifest => "remove manifest",
        CardStep::OpenImage => "open image", CardStep::WriteImage => "write image", CardStep::SaveImage => "save image",
        CardStep::CloseImage => "close image", CardStep::OpenManifest => "open manifest", CardStep::WriteManifest => "write manifest",
        CardStep::SaveManifest => "save manifest", CardStep::CloseManifest => "close manifest",
    };
    let _ = write!(Buffer::new(line), "Card step: {} (error {}) at {}; tries {}", name, failure.error, failure.at, failure.tries);
    true
}
pub(super) const fn status_buttons(busy: bool) -> SystemButtons<'static> {
    if busy { SystemButtons::none() } else { SystemButtons::back_only(b"Back") }
}
pub(super) fn online_buttons(online: OnlineCheck) -> SystemButtons<'static> {
    status_buttons(online.running())
}
pub fn render_online(view: &OnlineStatus<'_>, bar: &SystemBar, frame: Option<&mut Frame>) {
    render_online_to(view, false, bar, frame, &mut ());
}

fn render_online_to(view: &OnlineStatus<'_>, network_saved: bool, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink) {
    let mut page = SystemPage::primary(frame, bar, online_buttons(view.online), Some(b"Update"), targets);
    let c = page.canvas(); let mut line = [0; 96]; let text = online_text(view, network_saved, &mut line);
    if view.online != OnlineCheck::Downloading {
        c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(text), 24, PAGE_WIDTH, PAGE_BODY_TOP + 254);
        #[cfg(feature = "dev-usb")]
        {
            let mut step = [0; 64];
            if view.online == OnlineCheck::CardFailed && card_step_line(&view.card_failure, &mut step) {
                c.fixed_complete_paragraph(PAGE_LEFT,
                    PAGE_BODY_TOP + 14 + newt_ui_canvas::paragraph_rows(Some(text), 24, PAGE_WIDTH) * 33 + 16,
                    Some(&step), 21, PAGE_WIDTH, PAGE_BODY_TOP + 254);
            }
        }
    } else {
        c.text(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(text), 24, true, PAGE_WIDTH, true);
        progress_bar(c, u32::from(view.percent));
    }
}
pub(super) fn render<P, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>,
    targets: &mut impl HitTargetSink,
) {
    if view.page == UpdatePage::Online {
        render_online_to(&OnlineStatus { online: view.online, percent: view.percent, running: view.running,
            #[cfg(feature = "dev-usb")] card_failure: &view.card_failure },
            view.quick_start && view.commit == WifiCommit::Saved && !view.forgetting, bar, frame, targets);
        return;
    }
    if view.page == UpdatePage::Installing { render_installing(view.checking, view.percent, bar, frame); return; }
    let (busy, title) = match view.page {
        UpdatePage::Network => (view.committing, b"Wi-Fi".as_slice()),
        UpdatePage::Join => (view.join == WifiJoin::Joining, b"Wi-Fi".as_slice()),
        UpdatePage::Result => (view.issue == InstallIssue::None, b"Update".as_slice()),
        _ => return,
    };
    let mut page = SystemPage::primary(frame, bar, status_buttons(busy), Some(title), targets);
    let c = page.canvas();
    match view.page {
        UpdatePage::Network => { c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(network_result(view)), 24, PAGE_WIDTH, PAGE_BODY_TOP + 254); }
        UpdatePage::Join => { c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(join_result(view.join)), 24, PAGE_WIDTH, PAGE_BODY_TOP + 254); }
        UpdatePage::Result => {
            let other = focused_offer(view).is_some_and(|index| dispatch::firmware(&view.offers[index]));
            let mut line = [0; 96];
            c.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(result_text(view.issue, other, &mut line)), 24, PAGE_WIDTH, PAGE_BODY_TOP + 254);
        }
        _ => {}
    }
}

/// The same page body also serves partition progress while Core borrows the
/// focused manifest. No offer, manifest or secret is copied for this paint.
pub fn render_installing(checking: bool, percent: u8, bar: &SystemBar, frame: Option<&mut Frame>) {
    let mut page = SystemPage::primary(frame, bar, SystemButtons::none(), Some(b"Installing"), ());
    let c = page.canvas();
    let mut line = [0; 48];
    let _ = if checking { write!(Buffer::new(&mut line), "Checking the file…") }
        else { write!(Buffer::new(&mut line), "Writing… {}%", percent) };
    c.text(PAGE_LEFT, PAGE_BODY_TOP + 14, Some(&line), 24, true, PAGE_WIDTH, true);
    progress_bar(c, if checking { 0 } else { u32::from(percent) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_check_distinguishes_setup_and_join_failure() {
        let mut status = OnlineStatus { online: OnlineCheck::Unreachable, percent: 0, running: c"1.0.0",
            #[cfg(feature = "dev-usb")] card_failure: &CardFailure::default() };
        let mut line = [0; 96];
        assert_eq!(online_text(&status, false, &mut line), b"Newt couldn't check for updates. Try again later.");
        assert_eq!(online_text(&status, true, &mut line), b"Network saved. Newt couldn't check for updates. Try again later.");
        status.online = OnlineCheck::NoJoin;
        for saved in [true, false] {
            let text = online_text(&status, saved, &mut line);
            assert_eq!(text.starts_with(b"Network saved."), saved);
            assert!(text.ends_with(b"Open Settings, then Wi-Fi, then Test."));
        }
    }

    #[test]
    fn older_issue_does_not_claim_usb_is_required() {
        let expected = b"Nothing was changed. Newt's updater does not install older versions.";
        assert_eq!(result_text(InstallIssue::Older, false, &mut []), expected);
        assert_eq!(result_text(InstallIssue::Older, true, &mut []), expected);
    }

    #[test]
    fn wrong_device_result_names_the_reader() {
        use salamander_device::Target;
        let cases: [(Target, &[u8]); 2] = [
            (Target::X3, b"This update is for the Xteink X3. Nothing was installed."),
            (Target::A4, b"This update is for the EEGO A4. Nothing was installed."),
        ];
        for (target, expected) in cases {
            let mut line = [0; 96];
            assert_eq!(crate::cstr(result_text(InstallIssue::WrongDevice(Some(target)), false, &mut line)), expected);
        }
    }
}
