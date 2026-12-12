// SPDX-License-Identifier: MIT
//! Settings -> Sleep screen -> Holiday outfits: three opt-in holiday rows.
use crate::{Buffer, HolidayOutfits, para};
use core::fmt::Write;
use newt_core::app::SettingsNotice;
use newt_core::settings_contract::{HOLIDAY_OUTFITS, on_off};
use newt_system_ui::{ListRow, PAGE_BODY_TOP, PAGE_BOTTOM, PAGE_LEFT, PAGE_WIDTH, PageList, RowEnd, SystemBar, SystemPage};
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
    let list = PageList::new(PAGE_BODY_TOP, 3, Some(pos));
    let mut page = SystemPage::primary(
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
        let end = RowEnd::Value(on_off(on[i]).as_bytes());
        let row = ListRow { label: names[i].as_bytes(), end, target: i as u8, rule: i == 0 };
        page.list_row(list, i as u32, row);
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
    para(page.canvas(), PAGE_LEFT, list.note_top(3), note, 21, PAGE_WIDTH, PAGE_BOTTOM);
}
