// SPDX-License-Identifier: MIT
//! Settings -> Sleep screen -> Holiday outfits: three opt-in holiday rows.
use crate::{Buffer, HolidayOutfits, para};
use core::fmt::Write;
use newt_core::app::SettingsNotice;
use newt_core::settings_contract::{HOLIDAY_OUTFITS, on_off};
use newt_system_ui::{SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT, SYSTEM_CONTENT_WIDTH, SYSTEM_ROW_PITCH, SystemBar, SystemPage};
use newt_ui_canvas::Frame;

pub(crate) fn holiday_outfits(
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    focus: u32,
    choices: HolidayOutfits,
    notice: SettingsNotice,
    targets: &mut impl newt_system_ui::HitTargetSink,
) {
    let pos = focus.min(2);
    let mut page = SystemPage::collect(
        frame,
        bar,
        crate::buttons::holiday_outfits_buttons(pos),
        Some(HOLIDAY_OUTFITS.name.as_bytes()),
        targets,
    );
    // In HOLIDAY_OUTFITS' order.
    let on = [choices.halloween, choices.thanksgiving, choices.christmas];
    let names = const { HOLIDAY_OUTFITS.labels::<3>().texts };
    let mut buf = [0; 104];
    for i in 0..3 {
        let _ = write!(Buffer::new(&mut buf), "{}: {}", names[i], on_off(on[i]));
        page.selectable_row(SYSTEM_BODY_TOP, i as u32, Some(&buf), i as u32 == pos, i as u8);
    }
    let notes = [
        "Witch hat on October 31, when the clock is set.",
        "Pilgrim hat, scarf and pumpkin on US Thanksgiving, when the clock is set.",
        "Christmas hat on December 24 and 25, when the clock is set.",
    ];
    let failed = [
        SettingsNotice::HolidayHalloweenSaveFailed,
        SettingsNotice::HolidayThanksgivingSaveFailed,
        SettingsNotice::HolidayChristmasSaveFailed,
    ];
    let i = if bar.modality.shows_navigation_focus() {
        pos as usize
    } else if let Some(i) = failed.iter().position(|&failure| failure == notice) {
        i
    } else {
        return;
    };
    let note = if notice == failed[i] {
        let _ = write!(
            Buffer::new(&mut buf),
            "Could not confirm the save. {} stays {} for now and may change after a restart.",
            names[i],
            on_off(on[i])
        );
        &buf[..]
    } else {
        notes[i].as_bytes()
    };
    para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + 3 * SYSTEM_ROW_PITCH + 26, note, 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 284);
}
