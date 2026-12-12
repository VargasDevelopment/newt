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
    let mut page = SystemPage::collect(
        frame,
        bar,
        crate::buttons::settings_buttons(state, info.firmware_switch),
        Some(b"Settings"),
        targets,
    );
    let mut label = [0; 48];
    let mut note = [0; 128];
    let rows = state.settings_rows();
    for (i, r) in rows.iter().enumerate() {
        let mut b = Buffer::new(&mut label);
        let _ = match r {
            SettingsRow::TimeZone => write!(b, "{}: {}", const { TIME_ZONE.name }, time_zone_label(zone)),
            SettingsRow::TimeFormat => {
                write!(b, "{}: {}", const { TIME_FORMAT.name }, clock_format_label(bar.format))
            }
            // With no other firmware there is nothing to restart into; the note says how to add one.
            SettingsRow::FirmwareSwitch if info.firmware_switch == FirmwareSwitch::Missing => {
                b.write_str("Other firmware")
            }
            SettingsRow::FirmwareSwitch => {
                write!(b, "Restart into {}", info.other_firmware.title())
            }
            _ => b.write_str(match r {
                SettingsRow::SleepScreen => SLEEP_SCREEN.name,
                SettingsRow::Diagnostics => "Diagnostics",
                SettingsRow::ReadingStats => "Reading statistics",
                SettingsRow::Update => "Update",
                SettingsRow::Wifi => WIFI.name,
                SettingsRow::About => "About",
                SettingsRow::QuickStart => "Quick start",
                #[cfg(feature = "a4")]
                SettingsRow::Frontlight => newt_core::settings_contract::FRONTLIGHT.name,
                _ => "",
            }),
        };
        page.selectable_row(SYSTEM_BODY_TOP, i as u32, Some(&label), *r == row, i as u8);
    }
    let notice = state.settings_notice;
    let row = if bar.modality.shows_navigation_focus() {
        row
    } else {
        match notice {
            SettingsNotice::Saved | SettingsNotice::SaveFailed => SettingsRow::TimeZone,
            SettingsNotice::FormatSaved | SettingsNotice::FormatSaveFailed => SettingsRow::TimeFormat,
            SettingsNotice::UpdateNotStarted => SettingsRow::Update,
            SettingsNotice::WifiNotStarted => SettingsRow::Wifi,
            SettingsNotice::QuickStartSaveFailed => SettingsRow::QuickStart,
            _ if matches!(info.firmware_switch, FirmwareSwitch::Failed
                | FirmwareSwitch::SaveUnconfirmed | FirmwareSwitch::SwitchUnconfirmed) => SettingsRow::FirmwareSwitch,
            _ => return,
        }
    };
    if row == SettingsRow::FirmwareSwitch {
        switch_note(info.firmware_switch, info.other_firmware, &mut note);
    } else {
        let mut b = Buffer::new(&mut note);
        let _ = match row {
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
                        clock_format_label(bar.format),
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
            _ => return,
        };
    }
    let note_top = SYSTEM_BODY_TOP + rows.len() as i32 * SYSTEM_ROW_PITCH + 26;
    para(page.canvas(), SYSTEM_CONTENT_LEFT, note_top, &note, 21, SYSTEM_CONTENT_WIDTH, note_top + 129);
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
    if width(title, 32, true) <= SYSTEM_CONTENT_WIDTH {
        (title, None)
    } else {
        (b"Updated to", Some(version))
    }
}

fn about(frame: Option<&mut Frame>, bar: &SystemBar, view: AboutView, build: BuildIdentity<'_>, targets: &mut impl newt_system_ui::HitTargetSink) {
    let selected = view == AboutView::WhatsNewRow;
    let mut page = SystemPage::collect(
        frame,
        bar,
        crate::buttons::about_buttons(view),
        Some(named_copy!(ABOUT_TITLE, DEVICE_SHORT_NAME).as_bytes()),
        targets,
    );
    let heading = named_copy!(ABOUT_HEADING, DEVICE_NAME).as_bytes();
    text(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 14, heading, 24, true, SYSTEM_CONTENT_WIDTH);
    text(
        page.canvas(),
        SYSTEM_CONTENT_LEFT,
        SYSTEM_BODY_TOP + 65,
        b"Offline reading. Little apps.",
        21,
        false,
        SYSTEM_CONTENT_WIDTH,
    );
    let mut version = [0; 34];
    page.selectable_row(SYSTEM_BODY_TOP + 138, 0, Some(version_label(&mut version, b"Version: ", build.version)), !selected, 0);
    let mut line = [0; 48];
    if format_build_line(build, &mut line) {
        text(page.canvas(), SYSTEM_CONTENT_LEFT + INDENT, SYSTEM_BODY_TOP + 185, &line, 21, false, SYSTEM_CONTENT_WIDTH - INDENT);
    }
    page.selectable_row(SYSTEM_BODY_TOP + 138, 2, Some(b"What's new"), selected, 1);
    para(
        page.canvas(),
        SYSTEM_CONTENT_LEFT,
        SYSTEM_BODY_TOP + 313,
        b"Built on official FreeInk. Third-party source and font licenses are preserved.",
        21,
        SYSTEM_CONTENT_WIDTH,
        TEXT_BOTTOM,
    );
}
#[inline]
fn switch_stays(name: FirmwareName) -> &'static [u8] {
    match name {
        FirmwareName::Unknown => named_copy!(STAYS_UNLESS_REPLACED, DEVICE_SHORT_NAME),
        _ => named_copy!(STAYS_UNLESS_UPDATED, DEVICE_SHORT_NAME),
    }.as_bytes()
}
fn firmware(frame: Option<&mut Frame>, bar: &SystemBar, slot: FirmwareSwitch, name: FirmwareName, targets: &mut impl newt_system_ui::HitTargetSink) {
    let mut page = SystemPage::collect(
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
        para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 14, &buf, 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 154);
        return;
    }
    let _ = write!(
        b,
        "Newt saves your place, then restarts into {}.",
        name.title()
    );
    para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 14, &buf, 24, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 94);
    // Unnamed firmware (such as the X3's own) has no card picker; readnewt.com/install covers card and USB.
    // Whole strings, not a write!: a format call costs more flash than the repeated words.
    para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 110, switch_stays(name), 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 254);
    if slot != FirmwareSwitch::Available {
        switch_note(slot, name, &mut buf);
        para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 270, &buf, 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 394);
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
        if u.changes[0].is_none() || width(date, 21, true) > SYSTEM_CONTENT_WIDTH {
            return false;
        }
        for (i, s) in u.changes.iter().enumerate() {
            let Some(s) = s else { break };
            rows[i] = newt_ui_canvas::paragraph_rows(Some(s), 21, SYSTEM_CONTENT_WIDTH - INDENT);
            if rows[i] <= 0 {
                return false;
            }
            bottom += rows[i] * 30 + 6;
        }
        if bottom - 10 > TEXT_BOTTOM {
            return false;
        }
        text(c, SYSTEM_CONTENT_LEFT, top, date, 21, true, SYSTEM_CONTENT_WIDTH);
        top += 34;
        for (i, s) in u.changes.iter().enumerate() {
            let Some(s) = s else { break };
            c.rect(SYSTEM_CONTENT_LEFT + 6, top + 11, 4, 1, true);
            c.rect(SYSTEM_CONTENT_LEFT + 5, top + 12, 6, 4, true);
            c.rect(SYSTEM_CONTENT_LEFT + 6, top + 16, 4, 1, true);
            para(c, SYSTEM_CONTENT_LEFT + INDENT, top, s, 21, SYSTEM_CONTENT_WIDTH - INDENT, TEXT_BOTTOM);
            top += rows[i] * 30 + 6;
        }
        top += 14;
    }
    true
}
fn diagnostics(frame: Option<&mut Frame>, bar: &SystemBar, info: &DeviceInfo<'_>, targets: &mut impl newt_system_ui::HitTargetSink) {
    let mut page = SystemPage::collect(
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
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP - 7,
            Some(b"Wake details (this boot)"),
            21,
            true,
            SYSTEM_CONTENT_WIDTH,
            true,
        );
        let mut line_text = [0; 64];
        for line in 0..newt_wake_evidence::LINES {
            crate::format_wake_evidence_line(evidence, line, &mut line_text);
            c.text(
                SYSTEM_CONTENT_LEFT,
                SYSTEM_BODY_TOP + 30 + line as i32 * 30,
                Some(cstr(&line_text)),
                21,
                false,
                SYSTEM_CONTENT_WIDTH,
                true,
            );
        }
        c.text(
            SYSTEM_CONTENT_LEFT,
            SYSTEM_BODY_TOP + 439,
            Some(if info.storage().is_some() {
                b"Storage"
            } else {
                b"Wake"
            }),
            17,
            true,
            SYSTEM_CONTENT_WIDTH,
            true,
        );
        c.paragraph(SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 465, info.storage().or(info.wake), 21, SYSTEM_CONTENT_WIDTH, TEXT_BOTTOM);
        return;
    }
    let mut value = [0; 64];
    for (row, label) in [b"Battery".as_slice(), b"Voltage", b"Charging", b"Display", b"Memory"]
        .into_iter()
        .enumerate()
    {
        let y = SYSTEM_BODY_TOP + 7 + row as i32 * 83;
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
        text(c, SYSTEM_CONTENT_LEFT, y, label, 17, true, SYSTEM_CONTENT_WIDTH);
        text(
            c,
            SYSTEM_CONTENT_LEFT,
            y + 26,
            if row == 3 {
                info.panel.unwrap_or(b"Not reported")
            } else {
                &value
            },
            24,
            false,
            SYSTEM_CONTENT_WIDTH,
        );
    }
    text(
        c,
        SYSTEM_CONTENT_LEFT,
        SYSTEM_BODY_TOP + 422,
        if info.storage().is_some() {
            b"Storage"
        } else {
            b"Wake"
        },
        17,
        true,
        SYSTEM_CONTENT_WIDTH,
    );
    para(
        c,
        SYSTEM_CONTENT_LEFT,
        SYSTEM_BODY_TOP + 448,
        info.storage().or(info.wake).unwrap_or(b""),
        21,
        SYSTEM_CONTENT_WIDTH,
        TEXT_BOTTOM,
    );
}
/// Callback is called once only on ReadingStats, even with a null frame.
/// Scratch is independently borrowed; aliasing the output cannot be expressed.
pub fn render_device_ui(
    state: &AppState,
    info: &DeviceInfo<'_>,
    bar: &SystemBar,
    frame: Option<&mut Frame>,
    zone: TimeZone,
    scratch: Option<&mut Frame>,
    stats: Option<&mut dyn FnMut(StatsGraphPosition, u32) -> stats::StatsScreenView>,
    build: BuildIdentity<'_>,
    sleep: SleepScreenChoices,
    test_builds: TestBuilds,
    holidays: HolidayOutfits,
) {
    render_device_ui_to(state, info, bar, frame, zone, scratch, stats, build, sleep, test_builds, holidays, &mut ());
}

pub fn render_device_ui_to(
    state: &AppState,
    info: &DeviceInfo<'_>,
    bar: &SystemBar,
    mut frame: Option<&mut Frame>,
    zone: TimeZone,
    mut scratch: Option<&mut Frame>,
    mut stats: Option<&mut dyn FnMut(StatsGraphPosition, u32) -> stats::StatsScreenView>,
    build: BuildIdentity<'_>,
    sleep: SleepScreenChoices,
    test_builds: TestBuilds,
    holidays: HolidayOutfits,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    match device_page(state) {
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
            let mut page = SystemPage::collect(
                frame,
                bar,
                crate::buttons::whats_new_buttons(),
                Some(title),
                targets,
            );
            let mut top = SYSTEM_BODY_TOP;
            if let Some(version) = version {
                let line_top = SYSTEM_TITLE_TOP + TITLE_PITCH;
                text(page.canvas(), SYSTEM_CONTENT_LEFT, line_top, version, 32, true, SYSTEM_CONTENT_WIDTH);
                top += TITLE_PITCH;
            }
            draw_whats_new(page.canvas(), &WHATS_NEW, top);
        }
        DevicePage::ReadingStats => {
            #[cfg(feature = "a4")]
            let shown = state.stats.position(state.list_focus);
            #[cfg(not(feature = "a4"))]
            let shown = stats_graph_position(state.list_focus);
            let buttons = stats::stats_graph_buttons(shown.view);
            let mut page = SystemPage::collect(frame, bar, buttons, Some(b"Reading statistics"), targets);
            let view = shown.view;
            let data = stats
                .as_mut()
                .map(|source| source(shown, stats::stats_graph_days(SYSTEM_CONTENT_WIDTH)))
                .unwrap_or_default();
            if newt_core::frame::INPUT_CAPS.touch_first() && data.page.availability == stats::StatsAvailability::Ready {
                let tabs = Card { x: SYSTEM_CONTENT_LEFT, y: SYSTEM_BODY_TOP - 12, width: SYSTEM_CONTENT_WIDTH, height: 48 };
                for control in stats_touch::controls(tabs, SYSTEM_CARD.y + SYSTEM_CARD.height - 73, b"Summary", shown, data.earlier) {
                    control.draw(page.canvas());
                    if let Some(tap) = control.tap {
                        page.record_target(control.rect, Action::Activate, Some(tap.index()));
                    }
                }
            }
            stats::render_stats_graph_view(page.canvas(), view, &data);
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
                None, BuildIdentity::default(), SleepScreenChoices::default(), TestBuilds::default(),
                HolidayOutfits::default(), targets);
        };
        paint(&state, &mut targets);
        assert_eq!(targets.as_slice().len(), SettingsRow::ALL.len());
        let sleep = targets.as_slice()[SettingsRow::SleepScreen as usize];
        state.settings_row = SettingsRow::ALL[usize::from(sleep.index.unwrap())];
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
}
