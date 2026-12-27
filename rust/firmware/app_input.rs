// SPDX-License-Identifier: MIT
//! Short input views keep scheduling authority outside a suspended operation.
use newt_input_policy::native::QuiescedInput;
use newt_native_input_owner::{DevGate, InputTaskControl, TaskNotRunning};

pub enum TaskAccess<'loan, 'task> {
    Running(&'loan mut InputTaskControl<'task>),
    Suspended(DevGate<'loan>),
}
impl<'task> TaskAccess<'_, 'task> {
    pub fn gate(&mut self) -> DevGate<'_> {
        match self {
            Self::Running(task) => task.gate(),
            Self::Suspended(gate) => gate.reborrow(),
        }
    }
    pub fn reborrow(&mut self) -> TaskAccess<'_, 'task> {
        match self {
            Self::Running(task) => TaskAccess::Running(task),
            Self::Suspended(gate) => TaskAccess::Suspended(gate.reborrow()),
        }
    }
    /// Only the outer running controller may suspend. The callback receives
    /// its gate and the existing exclusion token, never the resume controller.
    pub fn with_suspended<R>(&mut self, operation: impl for<'scope> FnOnce(
        TaskAccess<'scope, 'task>, QuiescedInput<'scope>,
    ) -> R) -> Result<R, TaskNotRunning> {
        match self {
            Self::Running(task) => task.with_suspended(|gate, input| {
                operation(TaskAccess::Suspended(gate), input)
            }),
            Self::Suspended(_) => Err(TaskNotRunning),
        }
    }
}

impl super::Events<'_, '_> {
    /// Panels without the frontlight overlay still resolve the complete
    /// contact, including the lift after a swipe or hold has fired.
    pub fn take_panel(&mut self, touch: &mut newt_input_policy::touch_dispatch::DeviceTouch,
        #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] bridge: &mut crate::dev_usb::Bridge,
        #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] now: u32,
    ) -> Option<(newt_input_policy::touch_dispatch::PanelAction, bool)> {
        let touch = touch.get()?;
        #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
        if let Some(contact) = crate::app_dev::take_touch(bridge, self) {
            let mut action = None;
            for event in contact.samples(now) {
                action = touch.resolve(event).or(action);
            }
            return action.map(|action| (action, false));
        }
        touch.take(|| self.queue.try_receive_panel()).map(|action| (action, true))
    }
}
