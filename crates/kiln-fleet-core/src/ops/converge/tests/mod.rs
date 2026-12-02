mod alpha;
mod beta;
mod delta;
mod gamma;

use alloc::string::ToString;

pub(super) const NOW_MS: u64 = 1_800_000_000_000;

pub(super) fn spec(machine: &str, rev: &str, generation: u64) -> crate::drift::MachineSpec {
    crate::drift::MachineSpec {
        machine: machine.to_string(),
        target_rev: rev.to_string(),
        target_flake_ref: alloc::format!("github:OnixResearch/onix-core#{machine}"),
        spec_generation: generation,
        updated_ms: NOW_MS.saturating_sub(5_000),
    }
}

pub(super) fn ready_condition(generation: u64) -> crate::drift::MachineCondition {
    crate::drift::MachineCondition {
        kind: crate::drift::MachineConditionKind::Ready,
        status: crate::drift::ConditionStatus::True,
        observed_generation: generation,
        reason: "ready".to_string(),
        updated_ms: NOW_MS.saturating_sub(1_000),
    }
}

pub(super) fn degraded_condition(generation: u64, reason: &str) -> crate::drift::MachineCondition {
    crate::drift::MachineCondition {
        kind: crate::drift::MachineConditionKind::Degraded,
        status: crate::drift::ConditionStatus::True,
        observed_generation: generation,
        reason: reason.to_string(),
        updated_ms: NOW_MS.saturating_sub(1_000),
    }
}

pub(super) fn status(
    machine: &str,
    rev: Option<&str>,
    generation: u64,
    reported_ms: u64,
    conditions: alloc::vec::Vec<crate::drift::MachineCondition>,
) -> crate::drift::MachineObservedStatus {
    crate::drift::MachineObservedStatus {
        machine: machine.to_string(),
        observed_rev: rev.map(ToString::to_string),
        observed_generation: generation,
        system_path: Some(alloc::format!(
            "/nix/store/00000000000000000000000000000000-nixos-system-{machine}"
        )),
        conditions,
        reported_ms,
    }
}

pub(super) fn in_sync_host(machine: &str, rev: &str, generation: u64) -> super::HostReconcileInput {
    super::HostReconcileInput {
        machine: machine.to_string(),
        spec: Some(spec(machine, rev, generation)),
        status: Some(status(
            machine,
            Some(rev),
            generation,
            NOW_MS,
            alloc::vec![ready_condition(generation)],
        )),
        pause: None,
        active_attempts: 0,
        system_claim_held: false,
    }
}

pub(super) fn drifted_host(
    machine: &str,
    target_rev: &str,
    generation: u64,
) -> super::HostReconcileInput {
    super::HostReconcileInput {
        machine: machine.to_string(),
        spec: Some(spec(machine, target_rev, generation)),
        status: Some(status(
            machine,
            Some("rev-old"),
            generation.saturating_sub(1),
            NOW_MS,
            alloc::vec![ready_condition(generation.saturating_sub(1))],
        )),
        pause: None,
        active_attempts: 0,
        system_claim_held: false,
    }
}

pub(super) fn paused(reason: &str) -> crate::scheduling::PauseState {
    crate::scheduling::PauseState::Paused {
        reason: reason.to_string(),
        since_ms: NOW_MS.saturating_sub(10_000),
        drain_deadline_ms: NOW_MS.saturating_add(290_000),
    }
}

pub(super) fn reserve_input(
    current_revision: u64,
    reservation_state: super::RolloutReservationState,
) -> super::RolloutReserveInput {
    super::RolloutReserveInput {
        machine: "aspen1".to_string(),
        target_rev: "rev-new".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
        spec_generation: 5,
        observed_revision: 10,
        current_revision,
        prior_rev: "rev-old".to_string(),
        attempt_key: "attempt-1".to_string(),
        reservation_state,
    }
}
