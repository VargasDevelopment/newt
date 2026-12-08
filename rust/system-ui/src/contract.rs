// SPDX-License-Identifier: MIT
//! Lightweight, zero-overhead screen interaction contract linking a screen's
//! handled actions and physical inputs to its presented `SystemButtons`.
use crate::SystemButtons;
use newt_core::app::Action;

/// The four bottom-bar button rail slots, in hardware order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonSlot {
    Back = 0,
    Confirm = 1,
    Previous = 2,
    Next = 3,
}

/// Physical buttons that reach a system screen, making many-to-one physical to
/// logical mappings explicit (chin Left/Right and side rocker Up/Down share
/// `Action::Previous` and `Action::Next`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PhysicalInput {
    Back,
    Confirm,
    Left,
    Right,
    Up,
    Down,
    Power,
}

impl PhysicalInput {
    pub const ALL: [Self; 7] = [
        Self::Back,
        Self::Confirm,
        Self::Left,
        Self::Right,
        Self::Up,
        Self::Down,
        Self::Power,
    ];

    /// Standard non-Home system-screen logical action for this physical input.
    pub const fn system_action(self) -> Action {
        match self {
            Self::Back => Action::Back,
            Self::Confirm => Action::Activate,
            Self::Left | Self::Up => Action::Previous,
            Self::Right | Self::Down => Action::Next,
            Self::Power => Action::Sleep,
        }
    }

    /// Whether this input comes from the vertical side rocker rather than the
    /// bottom chin (used by 2D screens such as the Wi-Fi password keyboard).
    pub const fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }
}

/// Bottom-bar rail slot corresponding to a logical `Action`, if any.
pub const fn button_slot(action: Action) -> Option<ButtonSlot> {
    match action {
        Action::Back => Some(ButtonSlot::Back),
        Action::Activate => Some(ButtonSlot::Confirm),
        Action::Previous => Some(ButtonSlot::Previous),
        Action::Next => Some(ButtonSlot::Next),
        Action::Sleep | Action::Read => None,
    }
}

/// Compact 1-byte bitset of logical `Action`s for a screen state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActionSet(u8);

impl ActionSet {
    pub const EMPTY: Self = Self(0);
    /// Ordinary system screens accept Power/Sleep without a bottom-bar pill.
    pub const SYSTEM_SLEEP: Self = Self::single(Action::Sleep);
    pub const ALL_ACTIONS: [Action; 6] = [
        Action::Back,
        Action::Activate,
        Action::Previous,
        Action::Next,
        Action::Sleep,
        Action::Read,
    ];

    const fn bit(action: Action) -> u8 {
        1u8 << (action as u8)
    }

    pub const fn single(action: Action) -> Self {
        Self(Self::bit(action))
    }

    pub const fn with(self, action: Action) -> Self {
        Self(self.0 | Self::bit(action))
    }

    pub const fn with_if(self, condition: bool, action: Action) -> Self {
        if condition { self.with(action) } else { self }
    }

    pub const fn without(self, action: Action) -> Self {
        Self(self.0 & !Self::bit(action))
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, action: Action) -> bool {
        self.0 & Self::bit(action) != 0
    }

    pub const fn handles_physical(self, input: PhysicalInput) -> bool {
        self.contains(input.system_action())
    }
}

/// Mismatch between a screen's presented `SystemButtons` and its handled actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractViolation {
    /// A bottom-bar button is shown for an action that is not handled in this state.
    LabeledUnhandled(Action),
    /// A handled action with a bottom-bar slot is neither labeled nor declared unlabeled.
    UnlabeledHandled(Action),
    /// An action declared intentionally unlabeled is not actually handled in this state.
    UnlabeledUnhandled(Action),
    /// An action is declared intentionally unlabeled yet still shows a bottom-bar pill.
    RedundantUnlabeled(Action),
    /// Two physical inputs mapped to the same logical action disagree on availability.
    PhysicalAliasMismatch(PhysicalInput),
}

/// Declares the interaction contract of one screen state:
/// - `buttons`: the exact bottom-bar rail rendered for this state,
/// - `handled`: logical actions that are active in this state,
/// - `unlabeled`: handled actions that intentionally have no bottom-bar pill
///   (such as `Action::Sleep`, Easter-egg unlocks, or forgiving dismiss aliases).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonContract<'a> {
    pub buttons: SystemButtons<'a>,
    pub handled: ActionSet,
    pub unlabeled: ActionSet,
}

impl<'a> ButtonContract<'a> {
    pub const fn new(
        buttons: SystemButtons<'a>,
        handled: ActionSet,
        unlabeled: ActionSet,
    ) -> Self {
        Self { buttons, handled, unlabeled }
    }

    /// Derive the expected `handled` set from `buttons` plus `unlabeled` actions.
    pub const fn from_buttons(buttons: SystemButtons<'a>, unlabeled: ActionSet) -> Self {
        let handled = ActionSet::EMPTY
            .with_if(buttons.shows(ButtonSlot::Back), Action::Back)
            .with_if(buttons.shows(ButtonSlot::Confirm), Action::Activate)
            .with_if(buttons.shows(ButtonSlot::Previous), Action::Previous)
            .with_if(buttons.shows(ButtonSlot::Next), Action::Next)
            .union(unlabeled);
        Self { buttons, handled, unlabeled }
    }

    /// Validate that every bottom-bar slot matches `handled` and `unlabeled`.
    pub const fn check(self) -> Result<(), ContractViolation> {
        let mut i = 0;
        while i < ActionSet::ALL_ACTIONS.len() {
            let action = ActionSet::ALL_ACTIONS[i];
            let handled = self.handled.contains(action);
            let unlabeled = self.unlabeled.contains(action);
            let labeled = match button_slot(action) {
                Some(slot) => self.buttons.shows(slot),
                None => false,
            };
            if labeled && !handled {
                return Err(ContractViolation::LabeledUnhandled(action));
            }
            if labeled && unlabeled {
                return Err(ContractViolation::RedundantUnlabeled(action));
            }
            if unlabeled && !handled {
                return Err(ContractViolation::UnlabeledUnhandled(action));
            }
            if handled && !labeled && !unlabeled && button_slot(action).is_some() {
                return Err(ContractViolation::UnlabeledHandled(action));
            }
            i += 1;
        }
        Ok(())
    }

    /// Verify that a screen's actual logical dispatcher matches `buttons` and `unlabeled`.
    pub fn verify_dispatch(
        self,
        mut is_handled: impl FnMut(Action) -> bool,
    ) -> Result<(), ContractViolation> {
        let mut observed = ActionSet::EMPTY;
        for action in ActionSet::ALL_ACTIONS {
            if is_handled(action) {
                observed = observed.with(action);
            }
        }
        Self { buttons: self.buttons, handled: observed, unlabeled: self.unlabeled }.check()
    }

    /// Verify that a screen's physical input dispatcher agrees with `buttons`,
    /// `unlabeled`, and many-to-one physical aliases (`Left`/`Up`, `Right`/`Down`).
    pub fn verify_physical_dispatch(
        self,
        mut is_handled: impl FnMut(PhysicalInput) -> bool,
    ) -> Result<(), ContractViolation> {
        let mut seen = ActionSet::EMPTY;
        let mut observed = ActionSet::EMPTY;
        for input in PhysicalInput::ALL {
            let action = input.system_action();
            let handled = is_handled(input);
            if seen.contains(action) && observed.contains(action) != handled {
                return Err(ContractViolation::PhysicalAliasMismatch(input));
            }
            seen = seen.with(action);
            if handled {
                observed = observed.with(action);
            }
        }
        Self { buttons: self.buttons, handled: observed, unlabeled: self.unlabeled }.check()
    }
}
