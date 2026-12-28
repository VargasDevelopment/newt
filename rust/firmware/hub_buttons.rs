// SPDX-License-Identifier: MIT
use newt_core::app::Action;
use newt_hub_protocol::client::pairing::CODE_DIGITS;
use newt_system_ui::{ActionSet, ButtonContract, SystemButtons, clamped_list_buttons};

#[derive(Clone, Copy)]
pub(crate) enum HubButtons {
    Code(Option<usize>),
    /// 110-char Recovery Backup Base32 group entry; `last` is true on the final
    /// character of group 16.
    PaperCode { last: bool },
    /// The focused choice, where `true` is Same. `None` once Same is chosen:
    /// the exchange then waits on the other Newt and only Back cancels.
    Compare(Option<bool>),
    Remove { focus: usize, count: usize, confirmation: bool },
    LegacyRecovery,
}

impl HubButtons {
    pub(crate) const fn labels(self) -> SystemButtons<'static> {
        match self {
            Self::Code(None) | Self::Compare(None) => SystemButtons::back_only(b"Back"),
            Self::Code(Some(focus)) => SystemButtons::explicit(
                Some(b"Back"),
                Some(if focus == CODE_DIGITS - 1 { b"Done".as_slice() } else { b"Select" }),
                Some(b"-"),
                Some(b"+"),
            ),
            Self::PaperCode { last } => SystemButtons::explicit(
                Some(b"Back"),
                Some(if last { b"Done".as_slice() } else { b"Select" }),
                Some(b"-"),
                Some(b"+"),
            ),
            Self::Compare(Some(same)) =>
                clamped_list_buttons(Some(b"Back"), Some(b"Select"), !same as u32, 2),
            Self::Remove { focus, count, confirmation: false } =>
                clamped_list_buttons(Some(b"Back"), Some(b"Select"), focus as u32, count as u32),
            Self::Remove { confirmation: true, .. } =>
                SystemButtons::back_confirm(b"Back", Some(b"Remove")),
            Self::LegacyRecovery =>
                SystemButtons::back_confirm(b"Back", Some(b"Yes")),
        }
    }

    /// The rail is the whole contract: every shown button acts, and only
    /// Power acts unlabeled, so `action` reads the handled set from here.
    pub(crate) const fn contract(self) -> ButtonContract<'static> {
        ButtonContract::from_buttons(self.labels(), ActionSet::SYSTEM_SLEEP)
    }

    /// Previous/Next mean minus/plus in the editor. The side rocker is
    /// Up/Down, so its directions are reversed there.
    pub(crate) fn action(self, (action, side): (Action, bool)) -> Option<Action> {
        let action = match (self, action, side) {
            (Self::Code(Some(_)) | Self::PaperCode { .. }, Action::Previous, true) => Action::Next,
            (Self::Code(Some(_)) | Self::PaperCode { .. }, Action::Next, true) => Action::Previous,
            _ => action,
        };
        self.contract().handled.contains(action).then_some(action)
    }
}
