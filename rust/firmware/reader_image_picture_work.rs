// SPDX-License-Identifier: MIT
//! The held press borrows the same clock/panel between source operations.
use crate::{app_image::{Application, Events, Home, PressState}, app_runtime::display,
    home_startup::{ReaderScope, FirmwareCard}, reader_action::Trace, sdk::Sdk552,
    serial_console::SerialConsole};
use newt_c3_board::wake_role;
use newt_core::frame::Frame;
use newt_reader_ui::{SlowWork, ViewSettings};

// The source's logical-frame loan is reborrowed only while no source call runs.
pub(super) fn answer_slow(scope: &mut ReaderScope<'_, '_, '_, '_, SerialConsole, Sdk552, FirmwareCard>,
    ui: &mut Application<'_>, logical: &mut Frame, settings: ViewSettings, key: &str,
    control: &newt_input_policy::UiControl<'_>, trace: Trace<'_>,
    idle: &mut super::cover_idle::CoverIdleState, wake: &mut newt_wake_evidence::Evidence,
) {
    if ui.press != PressState::Deferred || control.cancelled() { return; }
    ui.press = PressState::Accepted;
    let work = if super::hints::receipt_present_on(scope.io, key) { SlowWork::Opening } else { SlowWork::FirstOpen };
    let started = scope.bus.panel.millis();
    ui.home_refresh.invalidate();
    ui.home_cover.release();
    let bar = if matches!(work, SlowWork::FirstOpen) {
        scope.clock.read_system_bar(&mut scope.bus, &ui.info, false)
    } else {
        newt_system_ui::SystemBar::new(None, scope.clock.format(), ui.info.battery_known, ui.info.battery_percent)
    };
    #[cfg(feature = "dev-usb")]
    let panels = Some(&mut *ui.panels);
    #[cfg(not(feature = "dev-usb"))]
    let panels = None;
    let cleanup = {
        wake_role!(Working(work));
        match display::working_panel(scope.bus.panel, &mut ui.displayed, work,
            &bar, settings, logical, panels, started, control, trace) {
            Ok(cleanup) => cleanup, Err(_) => crate::app_power::stop(),
        }
    };
    ui.press = if cleanup { PressState::AnsweredCleanup } else { PressState::AnsweredFast };
    let now = scope.bus.panel.millis();
    idle.painted(ui.app.screen, false, now);
    #[cfg(feature = "dev-usb")]
    wake.completed_paint(ui.app.screen, ui.displayed.generation);
    #[cfg(not(feature = "dev-usb"))]
    let _ = wake;
    control.restart(now);
}

impl super::Runtime {
    #[inline(never)]
    pub(super) fn answer_prepared_open_image<'name>(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &Events<'_, '_>, present: &'name mut [u8; 69],
    ) -> Option<&'name [u8; 69]> {
        if ui.press != PressState::Deferred { return None; }
        ui.press = PressState::Accepted;
        // The actual open can authenticate and compose cached chapter text
        // without waiting for the whole digest needed by a saved picture.
        if events.control.cancelled() { return None; }
        if let Some(name) = self.saved_chapter_cached_image(home, present) { return Some(name); }
        match self.show_picture_image(home, ui, logical, events) {
            Ok(true) => {
                events.control.restart(home.bus.board.millis());
                return None;
            }
            Ok(false) => {}
            Err(_) => crate::app_power::stop(),
        }
        let failed = self.session.as_ref().is_some_and(|session|
            session.verification.state() == crate::reader_verification::Verification::Failed);
        if !events.control.cancelled() && !failed {
            self.acknowledge_and_restart_image(home, ui, logical, SlowWork::Opening, events.control, events.action);
        }
        None
    }
}
