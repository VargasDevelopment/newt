// SPDX-License-Identifier: MIT
use super::*;
#[cfg(feature = "multi-wifi")]
use super::networks::{networks_buttons, render_networks};
#[cfg(not(feature = "multi-wifi"))]
use super::dispatch::{connect_focused, forget_focused, network_rows};
use super::dispatch::{can_check, firmware, order, present_count,
    returning, sets_up_wifi};
use crate::{Buffer, cstr};
use crate::device_copy::*;
use core::fmt::Write;
use newt_core::update_card::FILE_BYTES;
use newt_system_ui::*;
use newt_ui_canvas::{Frame, folded_name, paragraph_rows, text_width};

/// snprintf's byte-preserving concatenation into the caller's original buffer.
fn joined(out: &mut [u8], parts: &[&[u8]]) {
    if out.is_empty() { return; }
    let mut used = 0;
    for part in parts {
        let part = cstr(part);
        let n = part.len().min(out.len() - 1 - used);
        out[used..used + n].copy_from_slice(&part[..n]);
        used += n;
    }
    out[used] = 0;
}
pub(super) fn firmware_title(name: FirmwareName) -> &'static [u8] {
    match name { FirmwareName::Unknown => b"the other firmware", FirmwareName::CrossInk => b"CrossInk",
        FirmwareName::CrossPoint => b"CrossPoint", FirmwareName::Eego => b"EEGO's firmware" }
}
fn offer_label(offer: &UpdateOffer, out: &mut [u8; 48]) {
    if firmware(offer) && offer.readable && offer.name != FirmwareName::Unknown {
        joined(out, &[firmware_title(offer.name), b" ", &offer.manifest.version[..31]]);
    } else if firmware(offer) { joined(out, &[&offer.file]); }
    else if matches!(offer.image, SlotImage::WrongDevice(_)) { joined(out, &[b"Newt update"]); }
    else if !offer.readable { joined(out, &[b"Newt: unreadable file"]); }
    else { joined(out, &[b"Newt ", &offer.manifest.version]); }
}
fn refusal_note(offer: &UpdateOffer) -> &'static [u8] {
    if matches!(offer.image, SlotImage::WrongDevice(_)) {
        b"This update is for a different reader. Copy the A4 update files to the card."
    } else if firmware(offer) {
        if offer.manifest.size > newt_core::update_card::APP_SLOT_BYTES {
            b"This file is too large. Use an A4 app file, not a full backup."
        } else if offer.image == SlotImage::Newt {
            b"To update Newt, copy both newt.bin and newt.manifest to the card."
        } else {
            b"Newt can't read this firmware. Copy a complete A4 app file to the card."
        }
    } else if !offer.readable {
        b"Newt can't read the update manifest. Copy newt.bin and newt.manifest to the card again."
    } else {
        b"This version is older than the one installed. Check for updates or copy a newer version to the card."
    }
}
fn offer_note<P, S>(view: &UpdateView<'_, P, S>, offer: &UpdateOffer, note: &mut [u8; 160]) {
    if let SlotImage::WrongDevice(target) = offer.image {
        status::wrong_device_text(target, note);
        return;
    }
    if firmware(offer) {
        if offer.readable && offer.name != FirmwareName::Unknown {
            joined(note, &[b"From ", &offer.file, b". Newt stays installed beside it."]);
        } else if offer.readable {
            joined(note, &[b"Version ", &offer.manifest.version[..31], b". Newt stays installed beside it."]);
        } else if offer.image == SlotImage::Newt {
            joined(note, &[b"This file is Newt. Newt updates need newt.bin with its newt.manifest."]);
        } else { joined(note, &[named_copy!(NOT_FIRMWARE, DEVICE_SHORT_NAME).as_bytes()]); }
        return;
    }
    if !offer.readable { joined(note, &[b"Its manifest is not a Newt update file."]); return; }
    let newer = order(view, offer);
    joined(note, &[b"Build ", &offer.manifest.build, named_copy!(BUILD_RUNNING, DEVICE_SHORT_NAME).as_bytes(), view.running.to_bytes(), b".",
        if newer < 0 && newt_core::update_manifest::semver2_is_nightly(Some(view.running)) { b" Turn Test builds Off, then Check again." } else if newer < 0 { b" Newt's updater does not install older versions." } else if newer == 0 { b" It is installed." } else { b"" }]);
}
pub(super) fn list_buttons<P, S>(view: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    let offer = focused_offer(view);
    let count = present_count(view);
    let install = offer.is_some_and(|index| update_choice(view, index) != UpdateChoice::None);
    let check = check_focused(view);
    let wifi = sets_up_wifi(view);
    let returning = offer.is_some_and(|index| returning(view, &view.offers[index]));
    let confirm = if returning { Some(b"Return".as_slice()) } else if install { Some(b"Install".as_slice()) } else if check && can_check(view) { Some(b"Check".as_slice()) }
        else if check && wifi { Some(b"Open".as_slice()) } else { None };
    clamped_list_buttons(Some(b"Back"), confirm, u32::from(view.focus), count + 1)
}
fn render_list<P, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink) {
    let offer = focused_offer(view);
    let count = present_count(view);
    let check = check_focused(view);
    let wifi = sets_up_wifi(view);
    let returning = offer.is_some_and(|index| returning(view, &view.offers[index]));
    let list = PageList::new(PAGE_BODY_TOP, u32::from(count) + 1, Some(u32::from(view.focus)));
    let mut page = SystemPage::primary(frame, bar, list_buttons(view), Some(b"Update"), targets);
    let mut label = [0; 48]; let mut note = [0; 160]; let mut row = 0;
    for (index, each) in view.offers.iter().enumerate() {
        if !each.present { continue; }
        offer_label(each, &mut label);
        // A chevron promises a page: only offers that ask first get one, not an
        // offer that installs at once or one that cannot install.
        let end = if update_choice(view, index) == UpdateChoice::Confirm { RowEnd::Opens } else { RowEnd::None };
        let line = ListRow { label: cstr(&label), end, target: row as u8, rule: row == 0 };
        page.list_row(list, row, line); row += 1;
    }
    // Set up Wi-Fi opens the networks. Check starts the check itself.
    let (label, end): (&[u8], _) = if wifi { (b"Set up Wi-Fi", RowEnd::Opens) }
        else if can_check(view) { (CHECK_UPDATES, RowEnd::ACTION) }
        else { (CHECK_UPDATES, RowEnd::None) };
    page.list_row(list, row, ListRow { label, end, target: row as u8, rule: true });
    row += 1;
    let mut top = list.note_top(row);
    let c = page.canvas();
    let mut paragraph = |text: &[u8]| {
        let rows = paragraph_rows(Some(text), 21, PAGE_WIDTH);
        c.paragraph(PAGE_LEFT, top, Some(text), 21, PAGE_WIDTH, PAGE_BOTTOM);
        top += rows.max(1) * 30 + 16;
    };
    let show_focus = bar.modality.shows_navigation_focus();
    if let Some(index) = offer.filter(|_| cfg!(feature = "a4") && !show_focus && view.explain_refusal) {
        paragraph(refusal_note(&view.offers[index]));
    } else if show_focus && returning {
        if let Some(index) = offer {
            joined(&mut note, &[b"Return to the official release: ", view.running.to_bytes(), b" to ", &view.offers[index].manifest.version, b". This version is older."]);
            paragraph(&note);
        }
    } else if let Some(index) = offer.filter(|_| show_focus) { offer_note(view, &view.offers[index], &mut note); paragraph(&note); }
    else if !view.card_ready { paragraph(b"No card found. Insert the card, then open Update again."); }
    else if (show_focus || count == 0) && wifi { paragraph(SAVE_TO_CHECK); }
    else if show_focus || count == 0 { paragraph(b"Downloads a newer Newt from GitHub to the card with the saved Wi-Fi network."); }
    if check && view.card_ready && count == 0 {
        paragraph(b"Or copy newt.bin and newt.manifest to /Newt/Update/.");
        paragraph(b"To install another firmware, copy its .bin file there.");
    }
    if view.more_files { paragraph(b"Newt lists the first three .bin files in /Newt/Update/ by name."); }
    if view.rolled_back {
        joined(&mut note, &[b"The last update did not start. Newt went back to ", view.running.to_bytes(), b"."]);
        paragraph(&note);
    }
}
#[cfg(not(feature = "multi-wifi"))]
pub(super) fn networks_buttons<P, S>(view: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    if newt_core::frame::INPUT_CAPS.touch_first() && view.scan == WifiScan::Scanning {
        return SystemButtons::none();
    }
    let confirm = if view.network_focus == 0 { (view.scan != WifiScan::Scanning).then_some(b"Scan".as_slice()) }
        else { Some(if forget_focused(view) { b"Forget".as_slice() } else if connect_focused(view) { b"Test" } else { b"Pick" }) };
    clamped_list_buttons(Some(b"Back"), confirm, u32::from(view.network_focus), network_rows(view))
}
#[cfg(not(feature = "multi-wifi"))]
fn render_networks<P, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink) {
    let focus = Some(u32::from(view.network_focus));
    let list = PageList::new(PAGE_BODY_TOP, u32::from(network_rows(view)), focus);
    let mut page = SystemPage::primary(frame, bar, networks_buttons(view), Some(b"Wi-Fi networks"), targets);
    let mut name = [0; 64]; let mut label = [0; 80]; let mut row = 0;
    let scan_end = if view.scan != WifiScan::Scanning { RowEnd::ACTION } else { RowEnd::None };
    page.list_row(list, row, ListRow { label: b"Scan again", end: scan_end, target: 0, rule: true });
    for network in view.networks.iter().take(usize::from(view.network_count)) {
        row += 1;
        folded_name(Some(&network.name), b"Unnamed network", &mut name);
        let signal = if network.rssi >= -60 { b"Strong".as_slice() } else if network.rssi >= -70 { b"Good" } else { b"Weak" };
        let rule = row == 1 && !matches!(scan_end, RowEnd::Action);
        let line = ListRow { label: cstr(&name), end: RowEnd::Value(signal), target: row as u8, rule };
        page.list_row(list, row, line);
    }
    if view.saved.saved {
        folded_name(Some(&view.saved.name), b"Unnamed network", &mut name);
        for verb in [b"Test".as_slice(), b"Forget"] {
            row += 1; joined(&mut label, &[verb, b" ", &name]);
            let line = ListRow { label: cstr(&label), end: RowEnd::ACTION, target: row as u8, rule: verb == b"Test" };
            page.list_row(list, row, line);
        }
    }
    let note = match view.scan { WifiScan::Scanning => Some(b"Looking for networks...".as_slice()),
        WifiScan::Failed => Some(b"Newt could not look for networks.".as_slice()),
        WifiScan::Done if view.network_count == 0 => Some(b"No networks found.".as_slice()), _ => None };
    if let Some(note) = note { page.canvas().paragraph(PAGE_LEFT, list.note_top(row + 1), Some(note), 21, PAGE_WIDTH, PAGE_BOTTOM); }
}
pub(super) fn password_buttons<P: Password, S>(view: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    let (row, column) = keyboard::focus(view.symbols, view.shifted, view.key_row, view.key_column);
    let key = keyboard::key(view.symbols, view.shifted, row, column);
    let typed = view.password.size();
    let complete = typed >= PASSWORD_MINIMUM;
    let confirm = key.and_then(|key| match key.kind {
        keyboard::Kind::Text | keyboard::Kind::Space => (typed < PASSWORD_BYTES).then_some(b"Type".as_slice()),
        keyboard::Kind::Delete => (typed > 0).then_some(b"Delete".as_slice()),
        keyboard::Kind::Submit => complete.then_some(b"Save".as_slice()),
        keyboard::Kind::Shift | keyboard::Kind::Mode => Some(b"Switch"),
    });
    SystemButtons::explicit(Some(b"Back"), confirm, Some(b"Left"), Some(b"Right"))
}
/// Buttons move the keyboard's focus; a touch-first device has no buttons to name.
fn row_hint(show_focus: bool) -> Option<&'static [u8]> {
    show_focus.then_some(b"The side buttons move between rows.")
}
fn render_password<P: Password, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink) {
    let (row, column) = keyboard::focus(view.symbols, view.shifted, view.key_row, view.key_column);
    let complete = view.password.size() >= PASSWORD_MINIMUM;
    let mut page = SystemPage::primary(frame, bar, password_buttons(view), Some(b"Wi-Fi password"), targets);
    let mut text = [0; PASSWORD_BYTES + 1];
    let c = page.canvas();
    folded_name(Some(&view.joining.name), b"Unnamed network", &mut text);
    c.text(PAGE_LEFT, PAGE_BODY_TOP, Some(&text), 24, true, PAGE_WIDTH, true);
    const FIELD_TOP: i32 = PAGE_BODY_TOP + 44;
    c.outline(PAGE_LEFT, FIELD_TOP, PAGE_WIDTH, 52);
    let typed = view.password.size(); text[..typed].fill(b'*'); text[typed] = 0;
    c.text(PAGE_LEFT + 12, FIELD_TOP + 13, Some(&text), 24, false, PAGE_WIDTH - 24, true);
    let _ = write!(Buffer::new(&mut text), "{} {}.{}", typed, if typed == 1 { "character" } else { "characters" },
        if complete { "" } else { " At least 8." });
    c.text(PAGE_LEFT, FIELD_TOP + 72, Some(&text), 21, false, PAGE_WIDTH, true);
    if let Some(hint) = row_hint(bar.modality.shows_navigation_focus()) {
        c.paragraph(PAGE_LEFT, FIELD_TOP + 110, Some(hint), 21, PAGE_WIDTH, FIELD_TOP + 170);
    }
    const UNIT: i32 = PAGE_WIDTH / 20;
    // The keyboard's last row ends on the page's bottom.
    const KEYS_TOP: i32 = PAGE_BOTTOM - 4 * 54 - 50;
    const _: () = assert!(KEYS_TOP >= FIELD_TOP + 170, "the keys clear the hint text");
    for r in 0..keyboard::rows(view.symbols) {
        let count = keyboard::columns(view.symbols, view.shifted, r);
        let units: i32 = (0..count).filter_map(|k| keyboard::key(view.symbols, view.shifted, r, k)).map(|key| key.width).sum();
        let mut x = PAGE_LEFT + (PAGE_WIDTH - units * UNIT) / 2;
        let top = KEYS_TOP + i32::from(r) * 54;
        for k in 0..count {
            let Some(key) = keyboard::key(view.symbols, view.shifted, r, k) else { continue; };
            let width = key.width * UNIT; let focused = bar.modality.shows_navigation_focus() && r == row && k == column;
            let bold = key.kind == keyboard::Kind::Shift && view.shifted && !view.symbols;
            let byte = [key.byte];
            let label: &[u8] = match key.kind { keyboard::Kind::Text => byte.as_slice(), keyboard::Kind::Space => b"Space",
                keyboard::Kind::Delete => b"Del", keyboard::Kind::Submit => b"Save",
                keyboard::Kind::Mode => if view.symbols { b"ABC" } else { b"?123" },
                keyboard::Kind::Shift => if view.symbols { if view.shifted { b"123" } else { b"#+=" } } else { b"Shift" } };
            let c = page.canvas();
            if focused { c.rect(x + 2, top, width - 4, 50, true); } else { c.outline(x + 2, top, width - 4, 50); }
            c.text(x + (width - text_width(Some(label), 21, bold)) / 2, top + 13, Some(label), 21, bold, width - 6, !focused);
            let hit_left = if k == 0 { PAGE_CLIP.x } else { x };
            let hit_right = if k + 1 == count { PAGE_CLIP.x + PAGE_CLIP.width } else { x + width };
            // The whole cell, gaps and outer side strips included, so edge taps land on the outer keys.
            page.record_target(Card { x: hit_left, y: top - 2, width: hit_right - hit_left, height: 54 }, Action::Activate, Some(keyboard::target(r, k)));
            x += width;
        }
    }
}
pub(super) fn confirm_buttons<P, S>(view: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    let returning = focused_offer(view).is_some_and(|index| returning(view, &view.offers[index]));
    SystemButtons::back_confirm(b"Back", Some(if returning { b"Return" } else { b"Install" }))
}
#[inline]
fn confirm_return_note(name: FirmwareName, out: &mut [u8; 160]) {
    // Unnamed firmware (such as the X3's own) has no card picker; readnewt.com/install covers card and USB.
    joined(out, &[named_copy!(THEN_RESTARTS, DEVICE_SHORT_NAME).as_bytes(),
        if matches!(name, FirmwareName::Unknown | FirmwareName::Eego) { b"To return to Newt, visit readnewt.com/install." }
        else { b"To come back to Newt, install newt.bin from that firmware or a computer." }]);
}
fn render_confirm<P, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink) {
    let buttons = confirm_buttons(view);
    let mut page = SystemPage::primary(frame, bar, buttons, Some(b"Update"), targets);
    let Some(index) = focused_offer(view) else { return; };
    let bottom = confirm_text(view, &view.offers[index], page.canvas());
    if let Some(label) = buttons.confirm { page.confirm_row(label, || bottom); }
}
fn replacement_warning(other: &[u8], firmware: bool, returning: bool, out: &mut [u8; 160]) {
    if cfg!(feature = "a4") {
        joined(out, &[b"This update replaces ", other,
            b". Newt can't restore it from your full backup. Tap Back to keep it."]);
    } else if firmware {
        joined(out, &[b"It replaces ", other, named_copy!(ON_THIS, DEVICE_SHORT_NAME).as_bytes()]);
    } else {
        let suffix = if returning { named_copy!(ON_THIS, DEVICE_SHORT_NAME) }
            else { named_copy!(ON_THIS_UNTIL_COPIED, DEVICE_SHORT_NAME) };
        joined(out, &[b"This replaces ", other, suffix.as_bytes()]);
    }
}
/// The question and its notes; returns the top of the space below them.
fn confirm_text<P, S>(view: &UpdateView<'_, P, S>, offer: &UpdateOffer, c: &mut UiCanvas<'_>) -> i32 {
    let returning = returning(view, offer);
    let mut top = PAGE_BODY_TOP + 14;
    let mut paragraph = |text: &[u8], size: u32| {
        let rows = paragraph_rows(Some(text), size, PAGE_WIDTH);
        c.paragraph(PAGE_LEFT, top, Some(text), size, PAGE_WIDTH, PAGE_BOTTOM);
        top += rows.max(1) * (size as i32 + 9) + 16;
    };
    let mut text = [0; 160]; let other = firmware_title(view.target_name);
    if !firmware(offer) {
        if returning {
            joined(&mut text, &[b"Return to the official release? ", view.running.to_bytes(), b" to ", &offer.manifest.version, b". This version is older. Back keeps this version."]);
            paragraph(&text, 24);
        }
        if view.target == SlotImage::Other {
            replacement_warning(other, false, returning, &mut text);
            paragraph(&text, if returning { 21 } else { 24 });
        } else if !returning {
            paragraph(b"This version is already installed. Install it again?", 24);
        }
        return top;
    }
    let mut label = [0; 48]; offer_label(offer, &mut label);
    joined(&mut text, &[b"Install ", &label, b"?"]); paragraph(&text, 24);
    match view.target {
        SlotImage::Other => replacement_warning(other, true, false, &mut text),
        SlotImage::Newt => joined(&mut text, &[named_copy!(REPLACES_SPARE_NEWT, DEVICE_SHORT_NAME).as_bytes()]),
        SlotImage::Empty => joined(&mut text, &[b"No other firmware is installed, so nothing is replaced."]),
        SlotImage::Invalid | SlotImage::WrongDevice(_) => joined(&mut text, &[named_copy!(REPLACES_DAMAGED, DEVICE_SHORT_NAME).as_bytes()]),
    }
    paragraph(&text, 21);
    confirm_return_note(offer.name, &mut text);
    paragraph(&text, 21);
    top
}
pub fn update_buttons<P: Password, S>(view: &UpdateView<'_, P, S>) -> SystemButtons<'static> {
    match view.page {
        UpdatePage::List => list_buttons(view),
        UpdatePage::Confirm => confirm_buttons(view),
        UpdatePage::Installing => SystemButtons::none(),
        UpdatePage::Result => status::status_buttons(view.issue == InstallIssue::None),
        UpdatePage::Networks => networks_buttons(view),
        UpdatePage::Password => password_buttons(view),
        UpdatePage::Network => status::status_buttons(view.committing),
        UpdatePage::Join => status::status_buttons(view.join == WifiJoin::Joining),
        UpdatePage::Online => status::online_buttons(view.online),
    }
}
pub fn update_contract<P: Password, S>(view: &UpdateView<'_, P, S>) -> ButtonContract<'static> {
    let busy = match view.page {
        UpdatePage::Installing => true,
        UpdatePage::Online => view.online.running(),
        UpdatePage::Network => view.committing,
        UpdatePage::Join => view.join == WifiJoin::Joining,
        UpdatePage::Result => view.issue == InstallIssue::None,
        _ => false,
    };
    let unlabeled = if busy { ActionSet::EMPTY } else { ActionSet::SYSTEM_SLEEP };
    ButtonContract::from_buttons(update_buttons(view), unlabeled)
}
pub fn render_update<P: Password, S>(view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>) {
    render_update_to(view, bar, frame, &mut ());
}

pub fn render_update_to<P: Password, S>(
    view: &UpdateView<'_, P, S>, bar: &SystemBar, frame: Option<&mut Frame>, targets: &mut impl HitTargetSink,
) {
    match view.page {
        UpdatePage::List => render_list(view, bar, frame, targets),
        UpdatePage::Confirm => render_confirm(view, bar, frame, targets),
        UpdatePage::Networks => render_networks(view, bar, frame, targets),
        UpdatePage::Password => render_password(view, bar, frame, targets),
        _ => status::render(view, bar, frame, targets),
    }
}
const _: () = assert!(b"CrossPoint ".len() + 32 + 1 <= 48 && FILE_BYTES <= 48);

#[cfg(test)]
mod tests {
    use super::*;
    use newt_core::{update_manifest::UpdateKind, wifi_network_store::workflow::{NativeWipe, Secret}};

    struct Empty<const N: usize>([u8; N]);
    impl<const N: usize> Secret<N> for Empty<N> {
        fn size(&self) -> usize { 0 }
        fn bytes(&self) -> &[u8; N] { &self.0 }
        fn clear(&mut self, _: &dyn NativeWipe) {}
        fn fill(&mut self, _: usize, _: &dyn NativeWipe, _: &mut dyn FnMut(&mut [u8]) -> bool) -> bool { false }
    }
    impl Password for Empty<PASSWORD_BYTES> {
        fn append(&mut self, _: &[u8]) -> bool { false }
        fn erase(&mut self) -> bool { false }
    }

    #[cfg(feature = "a4")]
    #[test]
    fn replacement_names_only_the_identified_spare_and_never_promises_a_restore() {
        let mut text = [0; 160];
        for (firmware, returning) in [(false, false), (false, true), (true, false)] {
            replacement_warning(firmware_title(FirmwareName::Eego), firmware, returning, &mut text);
            assert_eq!(cstr(&text), b"This update replaces EEGO's firmware. Newt can't restore it from your full backup. Tap Back to keep it.");
            replacement_warning(firmware_title(FirmwareName::Unknown), firmware, returning, &mut text);
            assert_eq!(cstr(&text), b"This update replaces the other firmware. Newt can't restore it from your full backup. Tap Back to keep it.");
        }
    }

    #[test]
    fn older_offer_hint_recognizes_new_and_legacy_nightlies() {
        let mut offer = UpdateOffer { present: true, readable: true, ..UpdateOffer::default() };
        offer.manifest.kind = UpdateKind::Newt;
        offer.manifest.version[..5].copy_from_slice(b"0.5.0");
        offer.manifest.build[..12].copy_from_slice(b"0123456789ab");
        for (running, suffix) in [
            (c"0.5.1-dev.2611251500", b" Turn Test builds Off, then Check again.".as_slice()),
            (c"0.5.1-dev.20261125.1", b" Turn Test builds Off, then Check again.".as_slice()),
            (c"0.5.1", b" Newt's updater does not install older versions.".as_slice()),
        ] {
            let view = UpdateView::new(running, Empty([0; PASSWORD_BYTES]), Empty([0; 32]));
            let mut note = [0; 160];
            offer_note(&view, &offer, &mut note);
            assert!(cstr(&note).ends_with(suffix), "running={running:?}");
        }
    }

    #[test]
    fn network_scan_hides_touch_back_until_results_or_failure() {
        let mut view = UpdateView::new(c"0.6.0", Empty([0; PASSWORD_BYTES]), Empty([0; 32]));
        view.page = UpdatePage::Networks;
        #[cfg(feature = "multi-wifi")]
        { view.manager.menu = super::Menu::Nearby; }
        view.scan = WifiScan::Scanning;
        if cfg!(feature = "multi-wifi") || newt_core::frame::INPUT_CAPS.touch_first() {
            assert_eq!(update_buttons(&view), SystemButtons::none());
        } else {
            assert_eq!(update_buttons(&view), SystemButtons::back_only(b"Back"));
        }
        for scan in [WifiScan::Done, WifiScan::Failed] {
            view.scan = scan;
            assert_eq!(update_buttons(&view), SystemButtons::back_confirm(b"Back", Some(b"Scan")));
        }
    }

    #[test]
    fn every_drawn_key_has_its_own_touch_target() {
        use newt_core::{frame::SCREEN, hit_target::HitTargets};
        let mut view = UpdateView::new(c"0.6.0", Empty([0; PASSWORD_BYTES]), Empty([0; 32]));
        view.page = UpdatePage::Password;
        for (symbols, shifted) in [(false, false), (false, true), (true, false), (true, true)] {
            (view.symbols, view.shifted) = (symbols, shifted);
            let mut targets = HitTargets::<64>::new(SCREEN);
            render_update_to(&view, &SystemBar::default(), None, &mut targets);
            assert!(!targets.overflowed());
            let mut keys = 0;
            for row in 0..keyboard::rows(symbols) {
                for column in 0..keyboard::columns(symbols, shifted, row) {
                    let index = keyboard::target(row, column);
                    let hits = targets.as_slice().iter().filter(|target| target.index == Some(index)).count();
                    assert_eq!(hits, 1, "key {row},{column} of layout {symbols},{shifted}");
                    assert_eq!(keyboard::targeted(symbols, shifted, index), Some((row, column)));
                    keys += 1;
                }
            }
            assert!(keys <= keyboard::MOST_KEYS && targets.as_slice().len() <= PASSWORD_TARGETS);
            assert_eq!(targets.as_slice().iter().filter(|target| target.index.is_some()).count(), keys);
        }
    }

    struct Typed(usize, [u8; PASSWORD_BYTES]);
    impl Secret<PASSWORD_BYTES> for Typed {
        fn size(&self) -> usize { self.0 }
        fn bytes(&self) -> &[u8; PASSWORD_BYTES] { &self.1 }
        fn clear(&mut self, _: &dyn NativeWipe) {}
        fn fill(&mut self, _: usize, _: &dyn NativeWipe, _: &mut dyn FnMut(&mut [u8]) -> bool) -> bool { false }
    }
    impl Password for Typed {
        fn append(&mut self, _: &[u8]) -> bool { false }
        fn erase(&mut self) -> bool { false }
    }

    #[test]
    fn keyboard_targets_depend_only_on_the_layout() {
        // The update loop holds these targets through a typed key's repaint, so
        // what is typed, the focus and the modality must not move any key.
        use newt_core::{frame::{InteractionModality, RuntimeModality, SCREEN}, hit_target::HitTargets};
        let record = |layout: (bool, bool), typed, focus: (u8, u8), modality, targets: &mut HitTargets<64>| {
            let mut view = UpdateView::new(c"0.6.0", Typed(typed, [0; PASSWORD_BYTES]), Empty([0; 32]));
            view.page = UpdatePage::Password;
            (view.symbols, view.shifted) = layout;
            (view.key_row, view.key_column) = focus;
            render_update_to(&view, &SystemBar { modality, ..SystemBar::default() }, None, targets);
        };
        let touch = RuntimeModality::new(InteractionModality::TouchDirect);
        for layout in [(false, false), (false, true), (true, false), (true, true)] {
            let mut first = HitTargets::<64>::new(SCREEN);
            record(layout, 0, (0, 0), RuntimeModality::default(), &mut first);
            for (typed, focus, modality) in [(PASSWORD_MINIMUM, (2, 3), touch), (PASSWORD_BYTES, (3, 1), touch),
                                             (1, (1, 4), RuntimeModality::default())] {
                let mut again = HitTargets::<64>::new(SCREEN);
                record(layout, typed, focus, modality, &mut again);
                assert_eq!(first.as_slice(), again.as_slice(), "layout {layout:?}, {typed} typed");
            }
        }
    }

    #[test]
    fn letters_shift_keeps_identical_targets_while_symbols_shift_changes_them() {
        use newt_core::{frame::SCREEN, hit_target::HitTargets};
        let render = |symbols, shifted| {
            let mut view = UpdateView::new(c"0.6.0", Empty([0; PASSWORD_BYTES]), Empty([0; 32]));
            view.page = UpdatePage::Password;
            (view.symbols, view.shifted) = (symbols, shifted);
            let mut targets = HitTargets::<64>::new(SCREEN);
            render_update_to(&view, &SystemBar::default(), None, &mut targets);
            (targets, page_key(&view))
        };
        let (lower, lower_key) = render(false, false);
        let (upper, upper_key) = render(false, true);
        assert_eq!(lower.as_slice(), upper.as_slice());
        assert_eq!(lower_key, Some(UpdatePageKey::PasswordLetters));
        assert_eq!(upper_key, Some(UpdatePageKey::PasswordLetters));

        let (sym, sym_key) = render(true, false);
        let (sym_shift, sym_shift_key) = render(true, true);
        assert_ne!(sym.as_slice(), sym_shift.as_slice());
        assert_ne!(lower.as_slice(), sym.as_slice());
        assert_eq!(sym_key, Some(UpdatePageKey::PasswordSymbols { shifted: false }));
        assert_eq!(sym_shift_key, Some(UpdatePageKey::PasswordSymbols { shifted: true }));
    }

    #[test]
    fn keyboard_outer_keys_cover_horizontal_clip_strips_without_overlap() {
        use newt_core::{frame::SCREEN, hit_target::HitTargets};
        let clip_left = PAGE_CLIP.x as u16;
        let clip_right = (PAGE_CLIP.x + PAGE_CLIP.width) as u16;
        for (symbols, shifted) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut view = UpdateView::new(c"0.6.0", Empty([0; PASSWORD_BYTES]), Empty([0; 32]));
            view.page = UpdatePage::Password;
            (view.symbols, view.shifted) = (symbols, shifted);
            let mut targets = HitTargets::<64>::new(SCREEN);
            render_update_to(&view, &SystemBar::default(), None, &mut targets);
            let slice = targets.as_slice();
            let back = slice.iter().find(|t| t.action == Action::Back);
            for row in 0..keyboard::rows(symbols) {
                let count = keyboard::columns(symbols, shifted, row);
                let mut prev_right = None;
                for col in 0..count {
                    let index = keyboard::target(row, col);
                    let target = slice.iter().find(|t| t.index == Some(index)).expect("missing key target");
                    if let Some(back) = back {
                        assert!(target.rect.top >= back.rect.bottom, "key overlapped Back");
                    }
                    if col == 0 {
                        assert_eq!(target.rect.left, clip_left, "row {row} first key left edge");
                    } else {
                        assert_eq!(target.rect.left, prev_right.unwrap(), "row {row} col {col} gap/overlap");
                    }
                    if col + 1 == count {
                        assert_eq!(target.rect.right, clip_right, "row {row} last key right edge");
                    }
                    prev_right = Some(target.rect.right);
                }
            }
            // No two targets anywhere on the password screen may overlap.
            for (i, a) in slice.iter().enumerate() {
                for b in &slice[i + 1..] {
                    let disjoint = a.rect.right <= b.rect.left || b.rect.right <= a.rect.left
                        || a.rect.bottom <= b.rect.top || b.rect.bottom <= a.rect.top;
                    assert!(disjoint, "targets overlapped: {a:?} vs {b:?}");
                }
            }
        }
    }

    #[test]
    fn only_button_led_devices_name_the_side_buttons() {
        assert_eq!(row_hint(true), Some(b"The side buttons move between rows.".as_slice()));
        assert_eq!(row_hint(false), None);
    }

    #[test]
    fn confirm_return_note_fits_buffer_and_avoids_computer_only_claim_for_unknown() {
        let mut text = [0; 160];
        confirm_return_note(FirmwareName::Unknown, &mut text);
        let unknown = cstr(&text);
        assert_eq!(
            unknown,
            b"Newt stays installed. The X3 then restarts into the new firmware. To return to Newt, visit readnewt.com/install."
        );
        assert!(unknown.len() < text.len());
        assert!(paragraph_rows(Some(unknown), 21, PAGE_WIDTH) <= 4);

        confirm_return_note(FirmwareName::CrossPoint, &mut text);
        let known = cstr(&text);
        assert_eq!(
            known,
            b"Newt stays installed. The X3 then restarts into the new firmware. To come back to Newt, install newt.bin from that firmware or a computer."
        );
        assert!(known.len() < text.len());
    }
}
