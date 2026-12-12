// SPDX-License-Identifier: MIT
//! The hidden Developer page, opened from the first Newt: one row, Test builds.
use newt_core::app::SettingsNotice;
use newt_core::update_online::TestBuilds;
use newt_system_ui::{ListRow, PAGE_BODY_TOP, PAGE_BOTTOM, PAGE_LEFT, PAGE_WIDTH, PageList, RowEnd, SystemBar, SystemPage};
use newt_ui_canvas::Frame;

pub(crate) fn developer(frame: Option<&mut Frame>, bar: &SystemBar, test_builds: TestBuilds, notice: SettingsNotice, targets: &mut impl newt_system_ui::HitTargetSink) {
    let on = test_builds == TestBuilds::On;
    let list = PageList::new(PAGE_BODY_TOP, 1, Some(0));
    let mut page = SystemPage::primary(
        frame,
        bar,
        crate::buttons::developer_buttons(),
        Some(b"Developer"),
        targets,
    );
    let value: &[u8] = if on { b"On" } else { b"Off" };
    page.list_row(list, 0, ListRow { label: b"Test builds", end: RowEnd::Value(value), target: 0, rule: true });
    let note: &[u8] = match (notice == SettingsNotice::TestBuildsSaveFailed, on) {
        (true, true) => b"Could not confirm the save. Test builds stay On; after a restart they may change.",
        (true, false) => b"Could not confirm the save. Test builds stay Off; after a restart they may change.",
        _ => b"Update also offers test builds. They may be unstable.",
    };
    crate::para(page.canvas(), PAGE_LEFT, list.note_top(1), note, 21, PAGE_WIDTH, PAGE_BOTTOM);
}
