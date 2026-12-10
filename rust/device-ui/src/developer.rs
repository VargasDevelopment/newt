// SPDX-License-Identifier: MIT
//! The hidden Developer page, opened from the first Newt: one row, Test builds.
use newt_core::app::SettingsNotice;
use newt_core::update_online::TestBuilds;
use newt_system_ui::{SYSTEM_BODY_TOP, SYSTEM_CONTENT_LEFT, SYSTEM_CONTENT_WIDTH, SYSTEM_ROW_PITCH, SystemBar, SystemPage};
use newt_ui_canvas::Frame;

pub(crate) fn developer(frame: Option<&mut Frame>, bar: &SystemBar, test_builds: TestBuilds, notice: SettingsNotice, targets: &mut impl newt_system_ui::HitTargetSink) {
    let on = test_builds == TestBuilds::On;
    let mut page = SystemPage::collect(
        frame,
        bar,
        crate::buttons::developer_buttons(),
        Some(b"Developer"),
        targets,
    );
    let label: &[u8] = if on { b"Test builds: On" } else { b"Test builds: Off" };
    page.selectable_row(SYSTEM_BODY_TOP, 0, Some(label), true, 0);
    let note: &[u8] = match (notice == SettingsNotice::TestBuildsSaveFailed, on) {
        (true, true) => b"Could not confirm the save. Test builds stay On; after a restart they may change.",
        (true, false) => b"Could not confirm the save. Test builds stay Off; after a restart they may change.",
        _ => b"Update also offers test builds. They may be unstable.",
    };
    crate::para(page.canvas(), SYSTEM_CONTENT_LEFT, SYSTEM_BODY_TOP + SYSTEM_ROW_PITCH + 26, note, 21, SYSTEM_CONTENT_WIDTH, SYSTEM_BODY_TOP + 284);
}
