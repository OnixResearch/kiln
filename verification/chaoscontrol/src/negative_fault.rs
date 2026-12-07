//! `--negative-fault-check`: prove the ChaosControl oracle fails closed.
//!
//! Two invariant violations are injected on purpose and must surface as
//! unsatisfied `Always` properties, a `FAIL` verdict and a non-zero exit:
//!
//! 1. a mutant fencing gate that admits a stale (regressed) fencing token, and
//! 2. a replay digest corrupted by one nibble.
//!
//! Control properties prove the detectors themselves are sound: the real
//! monotonic gate and the real `kiln-fleet-core` guest-move state machine
//! reject the same stale fence, and an uncorrupted replay digest matches.

use kiln_fleet_core::guest_move::{
    DestinationAdmission, GuestCompatibilityProfile, GuestMoveRequest, GuestMoveSource,
    GuestMoveState, GuestMoveStepKind, GuestRunState, GuestSourceKind, plan_guest_move,
};
use kiln_types::ContentId;

use crate::{
    AssertionOracle, CampaignEvidenceReceipt, EVIDENCE_SCHEMA, PropertyKind, REQUIRED_VCPUS,
    execute_seed, seal_receipt,
};

/// Injected violation: a stale fencing token was accepted.
pub const STALE_FENCE_PROPERTY: &str = "kiln.negative.stale_fencing_token_rejected";
/// Injected violation: a corrupted replay digest went undetected.
pub const CORRUPT_REPLAY_PROPERTY: &str = "kiln.negative.corrupted_replay_digest_detected";
/// Control: the real monotonic gate rejects the stale token.
pub const CONTROL_GATE_PROPERTY: &str = "kiln.negative.control_monotonic_gate_rejects_stale_fence";
/// Control: the real guest-move state machine rejects a stale fence.
pub const CONTROL_GUEST_MOVE_PROPERTY: &str =
    "kiln.negative.control_guest_move_core_rejects_stale_fence";
/// Control: an untouched replay digest is byte-identical.
pub const CONTROL_REPLAY_PROPERTY: &str = "kiln.negative.control_uncorrupted_replay_digest_exact";

/// The exact properties the injected violations must leave unsatisfied.
pub const INJECTED_VIOLATIONS: [&str; 2] = [STALE_FENCE_PROPERTY, CORRUPT_REPLAY_PROPERTY];

const NEGATIVE_SEED: u64 = 0x4B49_4C4E_4E45_4701;
const NEGATIVE_STEPS: usize = 16;

/// Correct gate: a token is admitted only if it strictly advances.
struct MonotonicGate {
    highest: u64,
}

impl MonotonicGate {
    fn admit(&mut self, token: u64) -> bool {
        if token > self.highest {
            self.highest = token;
            true
        } else {
            false
        }
    }
}

/// Deliberately broken gate: tracks the high-water mark but admits everything.
struct StaleAcceptingGate {
    highest: u64,
}

impl StaleAcceptingGate {
    fn admit(&mut self, token: u64) -> bool {
        self.highest = self.highest.max(token);
        true
    }
}

fn cid(byte: u8) -> Option<ContentId> {
    ContentId::from_blake3_hex(format!("{byte:02x}").repeat(32)).ok()
}

fn guest_move_state() -> Option<GuestMoveState> {
    let profile = GuestCompatibilityProfile {
        vmm_version: "ch-42.0".to_owned(),
        vmm_binary: cid(0x11)?,
        kernel: cid(0x12)?,
        initrd: cid(0x13)?,
        cpu_profile: cid(0x14)?,
        memory_backing: cid(0x15)?,
        devices: cid(0x16)?,
        vcpus: 1,
        memory_mib: 1024,
    };
    let source = GuestMoveSource {
        attempt: cid(0x21)?,
        session: cid(0x22)?,
        vm: cid(0x23)?,
        work: cid(0x24)?,
        work_revision: 1,
        fence: 7,
        placement_version: 1,
        source_host: "britton-desktop".to_owned(),
        kind: GuestSourceKind::Guest,
        state: GuestRunState::Running,
        unresolved_prior_move: false,
        profile: profile.clone(),
    };
    let request = GuestMoveRequest {
        attempt: cid(0x21)?,
        session: cid(0x22)?,
        fence: 7,
        placement_version: 1,
        destination: "aspen3".to_owned(),
    };
    let destination = DestinationAdmission {
        host: "aspen3".to_owned(),
        profile,
        disk_ready: true,
        has_free_capacity: true,
        draining: false,
    };
    GuestMoveState::new(plan_guest_move(&source, &request, &destination, &[]).ok()?).ok()
}

/// Whether the real guest-move core refuses a step carrying a stale fence.
fn core_rejects_stale_fence() -> bool {
    guest_move_state().is_some_and(|mut state| {
        let stale = state.plan.request.fence.saturating_sub(1);
        let version = state.plan.request.placement_version;
        state
            .begin_step(GuestMoveStepKind::Pause, stale, version)
            .is_err()
    })
}

/// Flip the first character of a digest so it can never equal the original.
fn corrupt_digest(digest: &str) -> String {
    let mut chars = digest.chars();
    let flipped = if chars.next() == Some('0') { '1' } else { '0' };
    std::iter::once(flipped).chain(chars).collect()
}

/// Run the injected-violation scenario and return its sealed receipt. The
/// verdict is `FAIL` and [`INJECTED_VIOLATIONS`] are unsatisfied exactly when
/// the oracle fails closed.
#[must_use]
pub fn run_negative_fault_check() -> CampaignEvidenceReceipt {
    let mut oracle = AssertionOracle::new();

    // Violation 1: stale fencing token admitted by a mutant gate.
    let mut mutant = StaleAcceptingGate { highest: 0 };
    let mut real = MonotonicGate { highest: 0 };
    let sequence = [5_u64, 7, 6];
    let mut mutant_rejected_stale = true;
    let mut real_rejected_stale = false;
    for token in sequence {
        let mutant_admitted = mutant.admit(token);
        let real_admitted = real.admit(token);
        if token == 6 {
            mutant_rejected_stale = !mutant_admitted;
            real_rejected_stale = !real_admitted;
        }
    }
    oracle.record(
        STALE_FENCE_PROPERTY,
        PropertyKind::Always,
        mutant_rejected_stale,
    );
    oracle.record(
        CONTROL_GATE_PROPERTY,
        PropertyKind::Always,
        real_rejected_stale,
    );
    oracle.record(
        CONTROL_GUEST_MOVE_PROPERTY,
        PropertyKind::Always,
        core_rejects_stale_fence(),
    );

    // Violation 2: corrupted replay digest.
    let mut scratch = AssertionOracle::new();
    let first = execute_seed(NEGATIVE_SEED, NEGATIVE_STEPS, &mut scratch);
    let replay = execute_seed(NEGATIVE_SEED, NEGATIVE_STEPS, &mut scratch);
    let corrupted = corrupt_digest(&replay.fleet_digest);
    oracle.record(
        CORRUPT_REPLAY_PROPERTY,
        PropertyKind::Always,
        first.fleet_digest == corrupted,
    );
    oracle.record(
        CONTROL_REPLAY_PROPERTY,
        PropertyKind::Always,
        first.fleet_digest == replay.fleet_digest,
    );

    let unsatisfied_properties = oracle.unsatisfied();
    let verdict = if unsatisfied_properties.is_empty() {
        "PASS"
    } else {
        "FAIL"
    };
    seal_receipt(CampaignEvidenceReceipt {
        schema: EVIDENCE_SCHEMA.to_owned(),
        vcpus: REQUIRED_VCPUS,
        seeds: vec![NEGATIVE_SEED],
        steps_per_seed: NEGATIVE_STEPS,
        verdict: verdict.to_owned(),
        unsatisfied_properties,
        properties: oracle.tallies().clone(),
        seed_digests_blake3: format!(
            "b3:{}",
            blake3::hash(first.fleet_digest.as_bytes()).to_hex()
        ),
        canonical_blake3: String::new(),
        non_claims: vec![
            "Deliberate fault injection: a FAIL verdict here is the expected fail-closed result."
                .to_owned(),
            "Models a mutant fencing gate and a corrupted replay digest; it does not exercise live KVM hypercalls."
                .to_owned(),
        ],
    })
}

/// True when the receipt proves the oracle failed closed: verdict `FAIL`, exactly
/// the injected violations unsatisfied, and every control property satisfied.
#[must_use]
pub fn fails_closed_as_expected(receipt: &CampaignEvidenceReceipt) -> bool {
    let mut expected: Vec<String> = INJECTED_VIOLATIONS
        .iter()
        .map(|p| (*p).to_owned())
        .collect();
    expected.sort();
    let mut observed = receipt.unsatisfied_properties.clone();
    observed.sort();
    receipt.verdict == "FAIL"
        && observed == expected
        && [
            CONTROL_GATE_PROPERTY,
            CONTROL_GUEST_MOVE_PROPERTY,
            CONTROL_REPLAY_PROPERTY,
        ]
        .iter()
        .all(|control| {
            receipt
                .properties
                .get(*control)
                .is_some_and(crate::PropertyTally::is_satisfied)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.assurance.chaoscontrol.replay]
    #[test]
    fn injected_stale_fence_and_corrupted_replay_fail_closed() {
        let receipt = run_negative_fault_check();
        assert_eq!(receipt.verdict, "FAIL");
        assert!(!receipt.unsatisfied_properties.is_empty());
        for violation in INJECTED_VIOLATIONS {
            assert!(
                receipt
                    .unsatisfied_properties
                    .iter()
                    .any(|name| name == violation),
                "missing unsatisfied violation {violation}: {:?}",
                receipt.unsatisfied_properties
            );
        }
        assert!(fails_closed_as_expected(&receipt));
        assert!(receipt.canonical_blake3.starts_with("b3:"));
    }

    #[test]
    fn detectors_are_sound_so_the_failure_is_not_vacuous() {
        let receipt = run_negative_fault_check();
        for control in [
            CONTROL_GATE_PROPERTY,
            CONTROL_GUEST_MOVE_PROPERTY,
            CONTROL_REPLAY_PROPERTY,
        ] {
            assert!(
                receipt
                    .properties
                    .get(control)
                    .is_some_and(crate::PropertyTally::is_satisfied),
                "control {control} must hold"
            );
        }
        assert!(core_rejects_stale_fence());
    }

    #[test]
    fn negative_receipt_is_deterministic() {
        assert_eq!(run_negative_fault_check(), run_negative_fault_check());
    }

    #[test]
    fn a_pass_verdict_is_not_accepted_as_fail_closed() {
        let mut receipt = run_negative_fault_check();
        receipt.verdict = "PASS".to_owned();
        receipt.unsatisfied_properties.clear();
        assert!(!fails_closed_as_expected(&receipt));
    }
}
