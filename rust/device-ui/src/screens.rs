use crate::*;
use crate::{Buffer, cstr, para, text, width};
use crate::device_copy::*;
use core::fmt::Write;
use newt_core::clock_format::clock_format_label;
use newt_core::settings_contract::{SLEEP_SCREEN, TIME_FORMAT, TIME_ZONE, WIFI};
use newt_core::time_zone::{TIME_ZONE_LABELS, TimeZone, time_zone_label};
use newt_core::update_online::TestBuilds;
use newt_system_ui::*;
#[derive(Default, Clone, Copy)]
pub struct BuildIdentity<'a> {
    pub version: &'a [u8],
    pub id: Option<&'a [u8]>,
    pub date: Option<&'a [u8]>,
}
pub const FIRMWARE_BUILD: BuildIdentity<'static> = BuildIdentity {
    version: b"",
    id: None,
    date: None,
};
pub(crate) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
pub fn format_build_line(build: BuildIdentity<'_>, out: &mut [u8; 48]) -> bool {
    out[0] = 0;
    let (Some(id), Some(date)) = (build.id, build.date) else {
        return false;
    };
    let id = cstr(id);
    let date = cstr(date);
    if !(id.len() == 12 || id.len() == 18 && &id[12..] == b"-dirty")
        || !id[..12]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return false;
    }
    if date.len() != 10 || date[4] != b'-' || date[7] != b'-' {
        return false;
    }
    fn decimal(s: &[u8]) -> Option<u32> {
        s.iter().try_fold(0, |v, b| {
            b.is_ascii_digit().then(|| v * 10 + u32::from(b - b'0'))
        })
    }
    let (Some(year), Some(month), Some(day)) = (
        decimal(&date[..4]),
        decimal(&date[5..7]),
        decimal(&date[8..]),
    ) else {
        return false;
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return false;
    }
    let mut b = Buffer::new(out);
    let _ = write!(b, "Build {}", core::str::from_utf8(id).unwrap_or(""));
    if id.len() == 12 {
        let _ = write!(b, " · {} {}, {}", MONTHS[month as usize - 1], day, year);
    }
    true
}
fn settings(
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    state: &AppState,
    zone: TimeZone,
    info: &DeviceInfo<'_>,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    let row = state.settings_row;
    let rows = state.settings_rows();
    let count = rows.len() as u32;
    let list = PageList::new(PAGE_BODY_TOP, count, state.settings_position().map(|i| i as u32));
    let mut page = SystemPage::primary(
        frame,
        bar,
        crate::buttons::settings_buttons(state, info.firmware_switch),
        Some(b"Settings"),
        targets,
    );
    let mut restart = [0; 48];
    for (i, r) in rows.iter().enumerate() {
        let (label, end): (&[u8], _) = match r {
            SettingsRow::TimeZone => (TIME_ZONE.name.as_bytes(), RowEnd::Value(time_zone_label(zone).as_bytes())),
            SettingsRow::TimeFormat => {
                (TIME_FORMAT.name.as_bytes(), RowEnd::Value(clock_format_label(bar.format).as_bytes()))
            }
            // With no other firmware there is nothing to restart into; the note says how to add one.
            // Its tap is still accepted (a no-op), so it returns the page to touch like any row.
            SettingsRow::FirmwareSwitch if info.firmware_switch == FirmwareSwitch::Missing => {
                (b"Other firmware", RowEnd::Quiet(b"None"))
            }
            SettingsRow::FirmwareSwitch => {
                let _ = write!(Buffer::new(&mut restart), "Restart into {}", info.other_firmware.title());
                (cstr(&restart), RowEnd::Opens)
            }
            _ => (match r {
                SettingsRow::SleepScreen => SLEEP_SCREEN.name,
                SettingsRow::Diagnostics => "Diagnostics",
                SettingsRow::Apps => "Apps",
                SettingsRow::Update => "Update",
                SettingsRow::Wifi => WIFI.name,
                SettingsRow::About => "About",
                SettingsRow::QuickStart => "Quick start",
                #[cfg(feature = "a4")]
                SettingsRow::Frontlight => newt_core::settings_contract::FRONTLIGHT.name,
                #[cfg(feature = "hub")]
                SettingsRow::Sync => "Sync",
                _ => "",
            }.as_bytes(), RowEnd::Opens),
        };
        let rule = matches!(r, SettingsRow::TimeZone | SettingsRow::SleepScreen
            | SettingsRow::FirmwareSwitch | SettingsRow::About)
            || (cfg!(feature = "a4") && *r == SettingsRow::Update);
        page.list_row(list, i as u32, ListRow { label, end, target: i as u8, rule });
    }
    // Buttons describe the focused row; touch shows only a notice's note.
    let note_row = if bar.modality.shows_navigation_focus() {
        Some(row)
    } else {
        match state.settings_notice {
            SettingsNotice::Saved | SettingsNotice::SaveFailed => Some(SettingsRow::TimeZone),
            SettingsNotice::FormatSaved | SettingsNotice::FormatSaveFailed => Some(SettingsRow::TimeFormat),
            SettingsNotice::UpdateNotStarted => Some(SettingsRow::Update),
            SettingsNotice::WifiNotStarted => Some(SettingsRow::Wifi),
            SettingsNotice::QuickStartSaveFailed | SettingsNotice::QuickStartNoCard => Some(SettingsRow::QuickStart),
            _ if matches!(info.firmware_switch, FirmwareSwitch::Failed
                | FirmwareSwitch::SaveUnconfirmed | FirmwareSwitch::SwitchUnconfirmed) => Some(SettingsRow::FirmwareSwitch),
            _ => None,
        }
    };
    let mut note = [0; 128];
    if note_row.is_some_and(|r| settings_note(r, state.settings_notice, zone, bar.format, info, &mut note)) {
        para(page.canvas(), PAGE_LEFT, list.note_top(count), &note, 21, PAGE_WIDTH, PAGE_BOTTOM);
    }
}

/// The note under Settings for `row`, or false when it has none.
fn settings_note(
    row: SettingsRow, notice: SettingsNotice, zone: TimeZone, format: ClockFormat, info: &DeviceInfo<'_>,
    note: &mut [u8; 128],
) -> bool {
    if row == SettingsRow::FirmwareSwitch {
        switch_note(info.firmware_switch, info.other_firmware, note);
        return true;
    }
    let mut b = Buffer::new(note);
    let _ = match row {
        SettingsRow::QuickStart if notice == SettingsNotice::QuickStartNoCard => b.write_str(INSERT_CARD),
        SettingsRow::QuickStart if notice == SettingsNotice::QuickStartSaveFailed => {
            b.write_str("Could not confirm the save. After a restart it may change.")
        }
        SettingsRow::QuickStart => b.write_str("Walk through setup again."),
        SettingsRow::About => b.write_str("Newt's version and What's new."),
        SettingsRow::Update => b.write_str(if notice == SettingsNotice::UpdateNotStarted {
            "Save unconfirmed. Update not started. Open your book and go back to save again."
        } else {
            "Saves your place, then restarts to check for updates."
        }),
        SettingsRow::Wifi => b.write_str(if notice == SettingsNotice::WifiNotStarted {
            "Save unconfirmed. Wi-Fi not opened. Open your book and go back to save again."
        } else {
            "Saves your place, then restarts to set up Wi-Fi."
        }),
        SettingsRow::TimeZone | SettingsRow::TimeFormat => {
            let (failed, saved, value, help) = if row == SettingsRow::TimeZone {
                (
                    SettingsNotice::SaveFailed,
                    SettingsNotice::Saved,
                    time_zone_label(zone),
                    "Whole device. Sets the Home clock.",
                )
            } else {
                (
                    SettingsNotice::FormatSaveFailed,
                    SettingsNotice::FormatSaved,
                    clock_format_label(format),
                    "12-hour: 9:41 PM. 24-hour: 21:41.",
                )
            };
            if notice == failed {
                write!(
                    b,
                    "Could not confirm the save. Home keeps {}; after a restart it may change.",
                    value
                )
            } else {
                b.write_str(if notice == saved {
                    "Saved. Home shows this time."
                } else {
                    help
                })
            }
        }
        _ => return false,
    };
    true
}
// Leave room for the longest prefix and all 23 version bytes.
fn version_label<'a>(line: &'a mut [u8; 34], prefix: &[u8], version: &[u8]) -> &'a [u8] {
    let (head, tail) = line.split_at_mut(prefix.len());
    head.copy_from_slice(prefix);
    let count = version.len().min(tail.len());
    tail[..count].copy_from_slice(&version[..count]);
    &line[..prefix.len() + count]
}
const TITLE_PITCH: i32 = 40;
/// "Updated to <version>" on one title line when it fits. A longer test-build
/// version takes its own line under "Updated to" rather than losing its end;
/// official versions keep one line, so the notes keep their room. Official
/// and nightly versions fit that line (nightly dates checked through 2035);
/// a SemVer version with wide letters or build metadata may still be cut.
fn updated_title<'a>(line: &'a mut [u8; 34], version: &'a [u8]) -> (&'a [u8], Option<&'a [u8]>) {
    let title = version_label(line, b"Updated to ", version);
    if width(title, 32, true) <= PAGE_TITLE_WIDTH {
        (title, None)
    } else {
        (b"Updated to", Some(version))
    }
}

fn about(frame: Option<&mut Frame>, bar: &SystemBar, view: AboutView, build: BuildIdentity<'_>, targets: &mut impl newt_system_ui::HitTargetSink) {
    let selected = view == AboutView::WhatsNewRow;
    let list = PageList::new(PAGE_BODY_TOP + ABOUT_LIST_OFFSET, 2, Some(u32::from(selected)));
    let mut page = SystemPage::primary(
        frame,
        bar,
        crate::buttons::about_buttons(view),
        Some(named_copy!(ABOUT_TITLE, DEVICE_SHORT_NAME).as_bytes()),
        targets,
    );
    let heading = named_copy!(ABOUT_HEADING, DEVICE_NAME).as_bytes();
    text(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 8, heading, 24, true, PAGE_WIDTH);
    text(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 50, b"Offline reading.", 21, false, PAGE_WIDTH);
    let version = ListRow { label: b"Version", end: RowEnd::Value(build.version), target: 0, rule: true };
    page.list_row(list, 0, version);
    page.list_row(list, 1, ListRow { label: b"What's new", end: RowEnd::Opens, target: 1, rule: false });
    let mut top = list.note_top(2);
    let mut line = [0; 48];
    if format_build_line(build, &mut line) {
        text(page.canvas(), PAGE_LEFT, top, &line, 21, false, PAGE_WIDTH);
        top += 40;
    }
    para(
        page.canvas(),
        PAGE_LEFT,
        top,
        b"Built on official FreeInk. Third-party source and font licenses are preserved.",
        21,
        PAGE_WIDTH,
        PAGE_BOTTOM,
    );
}
/// About's heading and tagline sit above its rows.
const ABOUT_LIST_OFFSET: i32 = 96;
#[inline]
fn switch_stays(name: FirmwareName) -> &'static [u8] {
    match name {
        FirmwareName::Unknown => named_copy!(STAYS_UNLESS_REPLACED, DEVICE_SHORT_NAME),
        _ => named_copy!(STAYS_UNLESS_UPDATED, DEVICE_SHORT_NAME),
    }.as_bytes()
}
fn firmware(frame: Option<&mut Frame>, bar: &SystemBar, slot: FirmwareSwitch, name: FirmwareName, targets: &mut impl newt_system_ui::HitTargetSink) {
    let mut page = SystemPage::primary(
        frame,
        bar,
        crate::buttons::firmware_switch_buttons(slot),
        Some(b"Switch firmware"),
        targets,
    );
    let mut buf = [0; 128];
    let mut b = Buffer::new(&mut buf);
    if slot == FirmwareSwitch::Switching {
        let _ = write!(b, "Switching to {}…", name.title());
        para(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 14, &buf, 24, PAGE_WIDTH, PAGE_BODY_TOP + 154);
        return;
    }
    let _ = write!(
        b,
        "Newt saves your place, then restarts into {}.",
        name.title()
    );
    para(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 14, &buf, 24, PAGE_WIDTH, PAGE_BODY_TOP + 94);
    // Unnamed firmware (such as the X3's own) has no card picker; readnewt.com/install covers card and USB.
    // Whole strings, not a write!: a format call costs more flash than the repeated words.
    para(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 110, switch_stays(name), 21, PAGE_WIDTH, PAGE_BODY_TOP + 254);
    if slot != FirmwareSwitch::Available {
        switch_note(slot, name, &mut buf);
        para(page.canvas(), PAGE_LEFT, PAGE_BODY_TOP + 270, &buf, 21, PAGE_WIDTH, PAGE_BODY_TOP + 394);
    }
}
pub struct WhatsNewUpdate<'a> {
    pub date: Option<&'a [u8]>,
    pub changes: [Option<&'a [u8]>; 6],
}
include!(concat!(env!("OUT_DIR"), "/whats_new.rs"));
/// Draws whole updates from `top` down. It stops, returning false, at the
/// first update that is malformed or would not fit; older ones stay out too.
pub fn draw_whats_new(c: &mut UiCanvas<'_>, updates: &[WhatsNewUpdate<'_>], mut top: i32) -> bool {
    for u in updates {
        let mut rows = [0; 6];
        let mut bottom = top + 34;
        let Some(date) = u.date else { return false };
        if u.changes[0].is_none() || width(date, 21, true) > PAGE_WIDTH {
            return false;
        }
        for (i, s) in u.changes.iter().enumerate() {
            let Some(s) = s else { break };
            rows[i] = newt_ui_canvas::paragraph_rows(Some(s), 21, PAGE_WIDTH - INDENT);
            if rows[i] <= 0 {
                return false;
            }
            bottom += rows[i] * 30 + 6;
        }
        if bottom - 10 > PAGE_BOTTOM {
            return false;
        }
        text(c, PAGE_LEFT, top, date, 21, true, PAGE_WIDTH);
        top += 34;
        for (i, s) in u.changes.iter().enumerate() {
            let Some(s) = s else { break };
            c.rect(PAGE_LEFT + 6, top + 11, 4, 1, true);
            c.rect(PAGE_LEFT + 5, top + 12, 6, 4, true);
            c.rect(PAGE_LEFT + 6, top + 16, 4, 1, true);
            para(c, PAGE_LEFT + INDENT, top, s, 21, PAGE_WIDTH - INDENT, PAGE_BOTTOM);
            top += rows[i] * 30 + 6;
        }
        top += 14;
    }
    true
}
/// Why this boot happened, then any storage notice under it: a failed save must
/// not hide the reset that may explain it.
fn boot_notes(c: &mut UiCanvas<'_>, top: i32, info: &DeviceInfo<'_>) {
    for (y, label, note) in [(top, b"Wake".as_slice(), info.wake), (top + 60, b"Storage", info.storage())] {
        if let Some(note) = note {
            text(c, PAGE_LEFT, y, label, 17, true, PAGE_WIDTH);
            para(c, PAGE_LEFT, y + 26, note, 21, PAGE_WIDTH, PAGE_BOTTOM);
        }
    }
}
fn diagnostics(frame: Option<&mut Frame>, bar: &SystemBar, info: &DeviceInfo<'_>, targets: &mut impl newt_system_ui::HitTargetSink) {
    let mut page = SystemPage::primary(
        frame,
        bar,
        crate::buttons::diagnostics_buttons(),
        Some(b"Diagnostics"),
        targets,
    );
    let c = page.canvas();
    #[cfg(feature = "dev-usb")]
    if let Some(evidence) = info.wake_evidence.filter(|e| e.available) {
        c.text(
            PAGE_LEFT,
            PAGE_BODY_TOP - 7,
            Some(b"Wake details (this boot)"),
            21,
            true,
            PAGE_WIDTH,
            true,
        );
        let mut line_text = [0; 64];
        for line in 0..newt_wake_evidence::LINES {
            crate::format_wake_evidence_line(evidence, line, &mut line_text);
            c.text(
                PAGE_LEFT,
                PAGE_BODY_TOP + 30 + line as i32 * 30,
                Some(cstr(&line_text)),
                21,
                false,
                PAGE_WIDTH,
                true,
            );
        }
        boot_notes(c, PAGE_BODY_TOP + 439, info);
        return;
    }
    let mut value = [0; 64];
    for (row, label) in [b"Battery".as_slice(), b"Voltage", b"Charging", b"Display", b"Memory"]
        .into_iter()
        .enumerate()
    {
        let y = PAGE_BODY_TOP + 7 + row as i32 * 83;
        let mut b = Buffer::new(&mut value);
        let _ = match row {
            0 => {
                if info.battery_known {
                    write!(b, "{}%", info.battery_percent.min(100))
                } else {
                    b.write_str("Not measured yet")
                }
            }
            1 => {
                if info.millivolts_known {
                    write!(b, "{} mV", info.millivolts)
                } else {
                    b.write_str("Not reported")
                }
            }
            2 => b.write_str(if !info.charging_known {
                "Not reported"
            } else if info.charging {
                "Yes"
            } else {
                "No"
            }),
            4 => {
                if info.free_heap != 0 {
                    write!(b, "{} bytes free", info.free_heap)
                } else {
                    b.write_str("Not reported")
                }
            }
            _ => Ok(()),
        };
        text(c, PAGE_LEFT, y, label, 17, true, PAGE_WIDTH);
        text(
            c,
            PAGE_LEFT,
            y + 26,
            if row == 3 {
                info.panel.unwrap_or(b"Not reported")
            } else {
                &value
            },
            24,
            false,
            PAGE_WIDTH,
        );
    }
    boot_notes(c, PAGE_BODY_TOP + 422, info);
}
/// The firmware passes only the protocol's validated Origin. Keep the whole
/// authority visible, including a private Hub's port, even on a narrow page.
#[cfg(feature = "hub")]
pub fn draw_sync_origin(canvas: &mut UiCanvas<'_>, origin: &str) -> bool {
    canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 44, Some(origin.as_bytes()), 22, PAGE_WIDTH, PAGE_BOTTOM)
}

/// Scratch is independently borrowed; aliasing the output cannot be expressed.
pub fn render_device_ui(
    state: &AppState,
    info: &DeviceInfo<'_>,
    bar: &SystemBar,
    frame: Option<&mut Frame>,
    zone: TimeZone,
    scratch: Option<&mut Frame>,
    build: BuildIdentity<'_>,
    sleep: SleepScreenChoices,
    test_builds: TestBuilds,
    holidays: HolidayOutfits,
) {
    render_device_ui_to(state, info, bar, frame, zone, scratch, build, sleep, test_builds, holidays, &mut ());
}

/// The Reading history screen (`Screen::Stats`). `stats` reads the active view's
/// data once, even with a null frame.
pub fn render_stats_to(
    visit: &mut newt_core::reading_history::HistoryVisit,
    bar: &SystemBar,
    frame: Option<&mut Frame>,
    stats: &mut reading_history::HistorySource<'_>,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    reading_history::render_history_to(visit, bar, frame, stats, targets);
}

pub fn render_device_ui_to(
    state: &AppState,
    info: &DeviceInfo<'_>,
    bar: &SystemBar,
    mut frame: Option<&mut Frame>,
    zone: TimeZone,
    mut scratch: Option<&mut Frame>,
    build: BuildIdentity<'_>,
    sleep: SleepScreenChoices,
    test_builds: TestBuilds,
    holidays: HolidayOutfits,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    match device_page(state) {
        #[cfg(feature = "hub")]
        DevicePage::Sync => {
            use newt_core::app::SyncSetup;
            let buttons = crate::buttons::sync_buttons(state);
            let main = matches!(state.sync_setup, SyncSetup::Main | SyncSetup::MainUpgrade);
            if state.sync_forget {
                let mut page = SystemPage::primary(frame, bar, buttons, Some(b"Forget Sync"), targets);
                let warning: &[u8] = if main {
                    b"This is your main Newt. If you forget Sync, no Newt can add or remove Newts. Your places stay here."
                } else if state.sync_setup == SyncSetup::On {
                    b"This Newt stops syncing. Your places stay here. Only your main Newt can add or remove Newts."
                } else {
                    // Missing details or unfinished setup can hide the only main Newt.
                    b"This clears Sync setup here. If this is your main Newt, no Newt will be able to add or remove Newts. Your places stay here."
                };
                page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP, Some(warning), 24, PAGE_WIDTH, PAGE_BOTTOM);
                if state.settings_notice == SettingsNotice::SyncNotStarted {
                    page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP + 180, Some(b"Save unconfirmed. Forget didn't start."), 22, PAGE_WIDTH, PAGE_BOTTOM);
                }
                page.confirm_row(b"Forget", || PAGE_BODY_TOP + 260);
                return;
            }
            let rows = state.sync_setup.rows();
            let count = rows.len() as u32;
            let list = PageList::new(PAGE_BODY_TOP, count, Some(u32::from(state.list_focus)));
            let mut page = SystemPage::primary(frame, bar, buttons, Some(b"Sync"), targets);
            for (index, &row) in rows.iter().enumerate() {
                let label: &[u8] = match row {
                    SyncRow::SetUp => b"Set up",
                    SyncRow::Add => b"Add another Newt",
                    SyncRow::Join => b"Add this Newt",
                    SyncRow::Forget => b"Forget Sync on this Newt",
                    SyncRow::Remove => b"Remove a Newt",
                    SyncRow::Upgrade => b"Upgrade Sync security",
                    SyncRow::Restore => b"Restore Newt details",
                    SyncRow::On => b"Sync is on",
                    SyncRow::Off => b"Sync is off",
                    SyncRow::Unavailable => b"Sync setup is unavailable",
                };
                if row.selectable() {
                    page.list_row(list, index as u32, ListRow { label, end: RowEnd::Opens, target: index as u8, rule: false });
                } else {
                    text(page.canvas(), PAGE_LEFT, list.row_top(index as u32) + 14, label, 21, false, PAGE_WIDTH);
                }
            }
            if let Some(tag) = state.sync_tag {
                let mut label = *b"This Newt: 0000, main Newt";
                label[11..15].copy_from_slice(&crate::sync_digits(tag));
                let label = if main { &label[..] } else { &label[..15] };
                let y = list.note_top(count);
                page.canvas().paragraph(PAGE_LEFT, y, Some(label), 22, PAGE_WIDTH, PAGE_BOTTOM);
            }
            let note: &[u8] = match state.sync_setup {
                _ if state.settings_notice == SettingsNotice::SyncNotStarted =>
                    b"Save unconfirmed. Sync setup didn't start.",
                SyncSetup::Available =>
                    b"Sync needs Wi-Fi. First Newt? Choose Set up. Already using Newt Hub? Choose Add this Newt. Forget clears unfinished setup.",
                SyncSetup::Off => b"Sync is disabled. To start over, forget Sync and set up again.",
                SyncSetup::Unavailable => b"Can't verify Sync details. Check the card and try again.",
                SyncSetup::Details => b"Newt details are missing. Choose Restore Newt details to check the card.",
                SyncSetup::Main | SyncSetup::MainUpgrade | SyncSetup::On =>
                    b"To sync now, open a book and choose Sync in the reading menu.",
            };
            let y = list.note_top(count) + if state.sync_tag.is_some() { 55 } else { 0 };
            page.canvas().paragraph(PAGE_LEFT, y, Some(note), 22, PAGE_WIDTH, PAGE_BOTTOM);
        }
        DevicePage::Settings => {
            if !state.zone_list_open {
                settings(frame, bar, state, zone, info, targets);
                return;
            }
            if let Some(back) = scratch.as_deref_mut() {
                settings(Some(back), bar, state, zone, info, &mut ());
            } else {
                settings(frame.as_deref_mut(), bar, state, zone, info, &mut ());
            }
            let labels = TIME_ZONE_LABELS.map(|v| Some(v.as_bytes()));
            let mut list = ListOverlay::new(Some(TIME_ZONE.name.as_bytes()), &labels).expect("15 labels");
            list.current = Some(zone as u8);
            newt_system_ui::render_list_overlay_to(
                &list,
                state.list_focus,
                scratch.as_deref(),
                frame.as_deref_mut(),
                bar.modality,
                targets,
            );
            draw_frosted_system_header(bar, HomePlane::Monochrome, frame.as_deref_mut());
            draw_system_footer(
                frame,
                list_overlay_buttons(&list, state.list_focus),
                HomePlane::Monochrome,
            );
        }
        DevicePage::FirmwareSwitch => {
            firmware(frame, bar, info.firmware_switch, info.other_firmware, targets)
        }
        DevicePage::SleepScreen => crate::sleep::render_sleep_screen_settings_to(
            frame,
            bar,
            state.list_focus.into(),
            sleep,
            state.settings_notice,
            targets,
        ),
        DevicePage::About => about(frame, bar, state.about, build, targets),
        DevicePage::WhatsNew => {
            let mut line = [0; 34];
            let (title, version) = if state.about == AboutView::Updated {
                updated_title(&mut line, build.version)
            } else {
                (b"What's new".as_slice(), None)
            };
            let mut page = SystemPage::primary(
                frame,
                bar,
                crate::buttons::whats_new_buttons(),
                Some(title),
                targets,
            );
            let mut top = PAGE_BODY_TOP;
            // A version too long for the title takes the body's first line.
            if let Some(version) = version {
                text(page.canvas(), PAGE_LEFT, top, version, 32, true, PAGE_WIDTH);
                top += TITLE_PITCH + 8;
            }
            draw_whats_new(page.canvas(), &WHATS_NEW, top);
        }
        DevicePage::FirstNewt => crate::first_newt::first_newt(frame, bar, targets),
        DevicePage::Developer => crate::developer::developer(frame, bar, test_builds, state.settings_notice, targets),
        DevicePage::HolidayOutfits => crate::holiday_outfits::holiday_outfits(frame, bar, state.list_focus.into(), holidays, state.settings_notice, targets),
        DevicePage::Diagnostics => diagnostics(frame, bar, info, targets),
    }
}

#[cfg(test)]
#[path = "../../tests/device_ui/version_label.rs"]
mod tests;

#[cfg(test)]
mod touch_tests {
    use super::*;
    use newt_core::{app::{Action, Screen}, frame::{FRAME_BYTES, SCREEN}, hit_target::HitTargets};

    #[test]
    fn settings_and_subpages_emit_the_indices_their_dispatch_uses() {
        let mut targets = HitTargets::<16>::new(SCREEN);
        let mut frame = [0; FRAME_BYTES];
        let bar = SystemBar::default();
        let info = DeviceInfo::default();
        let mut state = AppState { screen: Screen::Device, ..AppState::default() };
        let mut paint = |state: &AppState, targets: &mut HitTargets<16>| {
            targets.clear(SCREEN, 0);
            render_device_ui_to(state, &info, &bar, Some(&mut frame), TimeZone::default(), None,
                BuildIdentity::default(), SleepScreenChoices::default(), TestBuilds::default(),
                HolidayOutfits::default(), targets);
        };
        paint(&state, &mut targets);
        assert_eq!(targets.as_slice().len(), state.settings_rows().len());
        let sleep = targets.as_slice()[SettingsRow::SleepScreen as usize];
        state.settings_row = state.settings_rows()[usize::from(sleep.index.unwrap())];
        assert!(newt_core::app::dispatch(&mut state, sleep.action));
        assert_eq!(device_page(&state), DevicePage::SleepScreen);
        paint(&state, &mut targets);
        let holidays = targets.as_slice()[3];
        state.list_focus = holidays.index.unwrap();
        assert!(newt_core::app::dispatch(&mut state, holidays.action));
        assert_eq!(device_page(&state), DevicePage::HolidayOutfits);
        assert!(newt_core::app::dispatch(&mut state, Action::Back));
        assert_eq!(device_page(&state), DevicePage::SleepScreen);
    }

    #[cfg(feature = "hub")]
    #[test]
    fn sync_origin_fits_even_with_a_maximum_length_host_and_port() {
        // The protocol permits 253 DNS bytes. Use wide glyphs in every label.
        let mut longest = [b'w'; 267];
        longest[..8].copy_from_slice(b"https://");
        for dot in [71, 135, 199] { longest[dot] = b'.'; }
        longest[261..].copy_from_slice(b":65535");
        for origin in ["https://hub.readnewt.com", "https://hub-founder.readnewt.com",
            "https://[::1]:8443", core::str::from_utf8(&longest).unwrap()] {
            assert!(draw_sync_origin(&mut UiCanvas::portrait(None), origin));
            assert!(UiCanvas::portrait(None).paragraph(26, PAGE_BODY_TOP + 44, Some(origin.as_bytes()), 22, 428, PAGE_BOTTOM));
        }
    }

    #[cfg(feature = "hub")]
    #[test]
    fn active_sync_shows_where_to_sync_now_below_the_device_tag() {
        let hint = b"To sync now, open a book and choose Sync in the reading menu.".as_slice();
        for (setup, settings_notice, note) in [
            (SyncSetup::Main, SettingsNotice::None, hint),
            (SyncSetup::MainUpgrade, SettingsNotice::None, hint),
            (SyncSetup::On, SettingsNotice::None, hint),
            (SyncSetup::On, SettingsNotice::SyncNotStarted, b"Save unconfirmed. Sync setup didn't start."),
        ] {
            let mut frame = [0; FRAME_BYTES];
            let state = AppState {
                screen: Screen::Device, row_open: true, settings_row: SettingsRow::Sync,
                sync_setup: setup, settings_notice, sync_tag: Some(1234), ..AppState::default()
            };
            render_device_ui(&state, &DeviceInfo::default(), &SystemBar::default(), Some(&mut frame),
                TimeZone::default(), None, BuildIdentity::default(), SleepScreenChoices::default(),
                TestBuilds::default(), HolidayOutfits::default());
            let count = setup.rows().len() as u32;
            let top = PageList::new(PAGE_BODY_TOP, count, None).note_top(count) + 55;
            let mut expected = [0; FRAME_BYTES];
            let mut canvas = UiCanvas::portrait(Some(&mut expected));
            assert!(canvas.paragraph(PAGE_LEFT, top, Some(note), 22, PAGE_WIDTH, PAGE_BOTTOM));
            assert!(UiCanvas::portrait(None).paragraph(26, top, Some(note), 22, 428, PAGE_BOTTOM));
            let stride = newt_core::frame::WIDTH / 8;
            let area = top as usize * stride..PAGE_BOTTOM as usize * stride;
            assert!(frame[area.clone()] == expected[area], "{setup:?}");
        }
    }

    #[test]
    fn diagnostics_names_the_boot_beside_a_storage_notice() {
        use newt_core::save_notice::{PAGE_HOME_SAVE_UNCONFIRMED, ReaderIssue};
        let longest = PAGE_HOME_SAVE_UNCONFIRMED.to_bytes();
        let paint = |wake: &'static [u8], storage| {
            let info = DeviceInfo { wake: Some(wake), ..DeviceInfo::default() }.with_storage_notice(storage, false);
            let mut frame = [0; FRAME_BYTES];
            diagnostics(Some(&mut frame), &SystemBar::default(), &info, &mut ());
            frame
        };
        let changed = |storage| {
            let (sag, wake) = (paint(b"brownout reset", storage), paint(b"power-button wake", storage));
            core::array::from_fn::<u8, FRAME_BYTES, _>(|i| sag[i] ^ wake[i])
        };
        assert!(changed(None).iter().any(|&byte| byte != 0));
        assert!(changed(Some(longest)) == changed(None), "a storage notice hid or moved the wake line");
        assert!(paint(b"power-on", Some(longest)) != paint(b"power-on", None), "the storage notice was lost");
        let issues = (0..=u8::MAX).filter_map(ReaderIssue::text_raw).map(|text| text.to_bytes());
        for notice in issues.chain([longest]) {
            let rows = newt_ui_canvas::paragraph_rows(Some(notice), 21, PAGE_WIDTH);
            // The lower of the two pages' notes; `paragraph` steps 30 px and clips a row by its own 26.
            assert!(PAGE_BODY_TOP + 439 + 60 + 26 + (rows - 1) * 30 + 26 <= PAGE_BOTTOM, "{rows} rows are clipped");
        }
    }

    #[test]
    fn whats_new_notes_are_nonempty_and_fit_screen() {
        assert!(!WHATS_NEW.is_empty());
        assert!(WHATS_NEW.iter().all(|u| u.date.is_some() && u.changes[0].is_some()));
        let mut frame = [0; FRAME_BYTES];
        let mut canvas = UiCanvas::new(
            Some(&mut frame),
            newt_core::frame::WIDTH as i32,
            newt_core::frame::HEIGHT as i32,
        );
        assert!(draw_whats_new(&mut canvas, &WHATS_NEW, PAGE_BODY_TOP));
    }
}
