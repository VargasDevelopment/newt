use super::{FirmwareName, SYSTEM_CONTENT_WIDTH, switch_stays, updated_title, version_label, width};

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
    // 2035 measures exactly the line's 428 px: '4' is the widest digit and
    // "0." kerns tighter. From 2040, a 4-digit counter may be cut.
    let widest = b"0.0.4-dev.20300404.4444";
    assert_eq!(updated_title(&mut line, widest), (b"Updated to".as_slice(), Some(widest.as_slice())));
    assert_eq!(width(widest, 32, true), SYSTEM_CONTENT_WIDTH);
}

#[test]
fn switch_firmware_unknown_copy_fits_above_switch_note() {
    let text = switch_stays(FirmwareName::Unknown);
    assert_eq!(
        text,
        b"Newt stays on this X3 unless the other firmware replaces it. To return to Newt, visit readnewt.com/install."
    );
    let rows = newt_ui_canvas::paragraph_rows(Some(text), 21, SYSTEM_CONTENT_WIDTH);
    assert!(rows > 0 && 256 + (rows - 1) * 30 + 26 <= 400, "rows={rows}");
}

#[test]
fn missing_firmware_hint_fits_with_an_extra_settings_row() {
    use super::{
        FirmwareSwitch, SettingsRow, SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT, SYSTEM_ROW_PITCH, SystemBar,
        SystemButtons, SystemPage, cstr, switch_note,
    };

    let mut note = [0; 128];
    switch_note(FirmwareSwitch::Missing, FirmwareName::Unknown, &mut note);
    let note = cstr(&note);
    assert!(note.windows(b"/Newt/Update/".len()).any(|part| part == b"/Newt/Update/"));
    assert!(note.ends_with(b"open Update."));

    // The layout that exposed the clipping had one more row than public Settings.
    let top = SYSTEM_BODY_TOP + (SettingsRow::ALL.len() as i32 + 1) * SYSTEM_ROW_PITCH + 26;
    let mut page = SystemPage::new(None, &SystemBar::default(), SystemButtons::none(), None);
    assert!(
        page.canvas().paragraph(SYSTEM_CONTENT_LEFT, top, Some(note), 21, SYSTEM_CONTENT_WIDTH, top + 129),
        "the Settings card clips the missing-firmware hint"
    );
}
