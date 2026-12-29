// SPDX-License-Identifier: MIT
//! Admission and teardown policy for a session in the reading boot.
#![forbid(unsafe_code)]

use salamander_device::{NetworkIsolation, WIFI_MEMORY};

pub const IN_PROCESS: bool = matches!(WIFI_MEMORY.isolation, NetworkIsolation::InProcessEligible);

/// Report only confirmed cleanup. A timeout or interruption that left ownership
/// uncertain rules out returning to the reader.
#[derive(Clone, Copy, Debug)]
pub struct TeardownAudit {
    pub radio_stopped: bool,
    pub deinitialized: bool,
    pub flash_fenced: bool,
    pub tls_frame_reclaimed: bool,
    pub secrets_wiped: bool,
    pub timed_out_dirty: bool,
    pub interrupted_dirty: bool,
}

impl TeardownAudit {
    /// No SDK operation has started and no owner has received secrets.
    pub const IDLE: Self = Self {
        radio_stopped: true, deinitialized: true, flash_fenced: false,
        tls_frame_reclaimed: true, secrets_wiped: true,
        timed_out_dirty: false, interrupted_dirty: false,
    };
}

pub enum SessionExit {
    Network(TeardownAudit),
    OtaActivation,
}

#[must_use]
#[derive(Debug, Eq, PartialEq)]
pub enum ExitAction {
    ReturnInPlace,
    FallbackRestart,
    MandatoryReboot,
}

impl SessionExit {
    pub const fn action(&self) -> ExitAction {
        self.action_for(WIFI_MEMORY.isolation)
    }

    const fn action_for(&self, isolation: NetworkIsolation) -> ExitAction {
        match (isolation, self) {
            (_, Self::OtaActivation) => ExitAction::MandatoryReboot,
            (NetworkIsolation::InProcessEligible, Self::Network(TeardownAudit {
                radio_stopped: true,
                deinitialized: true,
                flash_fenced: false,
                tls_frame_reclaimed: true,
                secrets_wiped: true,
                timed_out_dirty: false,
                interrupted_dirty: false,
            })) => ExitAction::ReturnInPlace,
            (_, Self::Network(_)) => ExitAction::FallbackRestart,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExitAction::*;
    use salamander_device::{a4, x3};

    const CLEAN: TeardownAudit = TeardownAudit {
        radio_stopped: true,
        deinitialized: true,
        flash_fenced: false,
        tls_frame_reclaimed: true,
        secrets_wiped: true,
        timed_out_dirty: false,
        interrupted_dirty: false,
    };

    fn check(exit: SessionExit, on_x3: ExitAction, on_a4: ExitAction) {
        assert_eq!(exit.action_for(x3::WIFI_MEMORY.isolation), on_x3);
        assert_eq!(exit.action_for(a4::WIFI_MEMORY.isolation), on_a4);
        assert_eq!(exit.action(), if cfg!(feature = "a4") { on_a4 } else { on_x3 });
    }

    #[test]
    fn only_eligible_devices_can_return_after_clean_teardown() {
        check(SessionExit::Network(CLEAN), FallbackRestart, ReturnInPlace);
    }

    #[test]
    fn each_dirty_condition_forces_restart() {
        for audit in [
            TeardownAudit { radio_stopped: false, ..CLEAN },
            TeardownAudit { deinitialized: false, ..CLEAN },
            TeardownAudit { flash_fenced: true, ..CLEAN },
            TeardownAudit { tls_frame_reclaimed: false, ..CLEAN },
            TeardownAudit { secrets_wiped: false, ..CLEAN },
            TeardownAudit { timed_out_dirty: true, ..CLEAN },
            TeardownAudit { interrupted_dirty: true, ..CLEAN },
        ] {
            check(SessionExit::Network(audit), FallbackRestart, FallbackRestart);
        }
    }

    #[test]
    fn ota_activation_always_reboots() {
        check(SessionExit::OtaActivation, MandatoryReboot, MandatoryReboot);
    }
}
