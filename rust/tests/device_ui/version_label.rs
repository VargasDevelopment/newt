use super::{FirmwareName, PAGE_TITLE_WIDTH, PAGE_WIDTH, switch_stays, updated_title, version_label, width};

#[test]
fn version_label_preserves_short_and_full_width_text() {
    let mut line = [0; 34];
    assert_eq!(
        version_label(&mut line, b"Version: ", b"0.2.0"),
        b"Version: 0.2.0"
    );
    assert_eq!(
        version_label(&mut line, b"Updated to ", b"0.2.1-dev.20261122.1234"),
        b"Updated to 0.2.1-dev.20261122.1234"
    );
}

#[test]
fn updated_title_shows_the_whole_version() {
    let mut line = [0; 34];
    assert_eq!(
        updated_title(&mut line, b"0.4.0"),
        (b"Updated to 0.4.0".as_slice(), None)
    );
    // The widest 23-character nightly (tools/nightly.py) with a date through
    // 2035 ('4' is the widest digit) does not fit beside "Updated to", so it
    // takes the body's first line, which holds it whole.
    let widest = b"0.0.4-dev.20300404.4444";
    assert_eq!(updated_title(&mut line, widest), (b"Updated to".as_slice(), Some(widest.as_slice())));
    assert!(width(b"Updated to", 32, true) <= PAGE_TITLE_WIDTH);
    assert!(width(widest, 32, true) <= PAGE_WIDTH);
}

#[test]
fn switch_firmware_unknown_copy_fits_above_switch_note() {
    let text = switch_stays(FirmwareName::Unknown);
    assert_eq!(
        text,
        b"Newt stays on this X3 unless the other firmware replaces it. To return to Newt, visit readnewt.com/install."
    );
    let rows = newt_ui_canvas::paragraph_rows(Some(text), 21, PAGE_WIDTH);
    assert!(rows > 0 && 256 + (rows - 1) * 30 + 26 <= 400, "rows={rows}");
}

#[test]
fn every_settings_note_fits_the_room_its_list_keeps() {
    use super::{
        ClockFormat, Consent, DeviceInfo, FirmwareSwitch, LIST_NOTE_SPACE, SettingsNotice, SettingsRow, TimeZone, cstr,
        settings_note, switch_note,
    };

    let mut note = [0; 128];
    switch_note(FirmwareSwitch::Missing, FirmwareName::Unknown, &mut note);
    let hint = cstr(&note);
    assert!(hint.windows(b"/Newt/Update/".len()).any(|part| part == b"/Newt/Update/"));
    assert!(hint.ends_with(b"open Update."));

    // Settings reserves LIST_NOTE_SPACE under its rows: verify the real row count keeps room for two 21 px lines.
    let count = SettingsRow::ALL.len() as u32;
    let list = super::PageList::new(super::PAGE_BODY_TOP, count, None);
    let lines = (super::PAGE_BOTTOM - list.note_top(count) - 26) / 30 + 1;
    assert!(lines >= 2, "Settings ({count} rows) leaves room for only {lines} note line(s)");
    assert_eq!(lines, (LIST_NOTE_SPACE - 26 - 10) / 30 + 1);
    let notices = [SettingsNotice::None, SettingsNotice::Saved, SettingsNotice::SaveFailed, SettingsNotice::FormatSaved,
        SettingsNotice::FormatSaveFailed, SettingsNotice::UpdateNotStarted, SettingsNotice::WifiNotStarted,
        SettingsNotice::QuickStartSaveFailed, SettingsNotice::QuickStartNoCard,
        SettingsNotice::ShareActivityOnFailed, SettingsNotice::ShareActivityOffFailed,
        SettingsNotice::ShareActivityReadFailed];
    let switches = [FirmwareSwitch::Missing, FirmwareSwitch::Available, FirmwareSwitch::Failed,
        FirmwareSwitch::SaveUnconfirmed, FirmwareSwitch::SwitchUnconfirmed];
    let names = [FirmwareName::Unknown, FirmwareName::CrossInk, FirmwareName::CrossPoint];
    let mut checked = 0;
    for zone in (0..).map_while(TimeZone::from_id) {
        for format in [ClockFormat::TwelveHour, ClockFormat::TwentyFourHour] {
            for notice in notices {
                for firmware_switch in switches {
                    for other_firmware in names {
                        let info = DeviceInfo { firmware_switch, other_firmware, ..DeviceInfo::default() };
                        for (row, share) in SettingsRow::ALL.into_iter().flat_map(|row|
                            [None, Some(Consent::Unset), Some(Consent::No), Some(Consent::Yes)].map(|share| (row, share)))
                        {
                            if settings_note(row, notice, zone, format, &info, share, &mut note) {
                                let rows = newt_ui_canvas::paragraph_rows(Some(cstr(&note)), 21, PAGE_WIDTH);
                                assert!((1..=lines).contains(&rows), "{:?}", core::str::from_utf8(cstr(&note)));
                                checked += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 0);
}
