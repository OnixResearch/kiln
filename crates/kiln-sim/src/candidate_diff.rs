//! Pairwise candidate execution differential parity driver backed by
//! `differential-execution-core`.
//!
//! Compares normalized candidate build outputs, failure classes, and receipt
//! digests across independent execution backends (`kiln-adapter-lattice`,
//! `kiln-hosted`, and local `kiln-nix-build`) while stripping declared
//! non-semantic execution metadata (wall-clock timestamps, worker hostnames).
// r[impl kiln.eco.assurance.differential]
// r[impl kiln.eco.assurance.differential.build]

use std::collections::BTreeMap;

use differential_execution_core::{
    CanonicalValue, CaseDraft, ComparisonReport, ComparisonVerdict, EntropyBinding, Identity,
    NormalizedObservation, ObservationBounds, ObservationProfiles, OptionalOutcome, ReplayArtifact,
    ReplayContext, ResourceOutcome, SemanticEvent, admit_case, admit_independent_backends,
    admit_observation, build_replay_artifact, compare_pairwise, validate_replay,
};
use serde::{Deserialize, Serialize};

use crate::rng::SimRng;

const BUILD_CASE_PROGRAM_TAG: &[u8] = b"kiln-sim.candidate-execution-diff.v1";
const BUILD_CASE_EFFECTS_TAG: &[u8] = b"kiln-sim.candidate-build-backends.v1";
const BUILD_BACKEND_COHORT_TAG: &[u8] = b"kiln-sim.build-backend-cohort.v1";
const BUILD_RUNTIME_COHORT_TAG: &[u8] = b"kiln-sim.build-runtime-cohort.v1";
const BUILD_ADAPTER_CONTRACT_TAG: &[u8] = b"kiln-sim.build-adapter-contract.v1";
const BUILD_NORMALIZATION_TAG: &[u8] = b"kiln-sim.build-normalization.v1";
const BUILD_VALUE_SCHEMA_TAG: &[u8] = b"kiln-sim.build-manifest-canonical.v1";
const BUILD_RESOURCE_CLASS_TAG: &[u8] = b"kiln-sim.build-resource-class.v1";

/// Independent build execution backend class.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateBuildBackend {
    Lattice,
    Hosted,
    LocalNix,
}

impl CandidateBuildBackend {
    const fn backend_id_bytes(self) -> &'static [u8] {
        match self {
            Self::Lattice => b"kiln-sim.backend.kiln-adapter-lattice.v1",
            Self::Hosted => b"kiln-sim.backend.kiln-hosted.v1",
            Self::LocalNix => b"kiln-sim.backend.kiln-nix-build.v1",
        }
    }

    const fn adapter_id_bytes(self) -> &'static [u8] {
        match self {
            Self::Lattice => b"kiln-sim.adapter.lattice-workflow.v1",
            Self::Hosted => b"kiln-sim.adapter.hosted-runner.v1",
            Self::LocalNix => b"kiln-sim.adapter.local-nix-store.v1",
        }
    }
}

/// Pinned exact-revision candidate build specification submitted to every backend.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CandidateBuildInput {
    pub seed: u64,
    pub candidate_revision: String,
    pub drv_paths: Vec<String>,
    pub fail_step_index: Option<usize>,
}

/// Canonical semantic failure classification shared across build backends.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildFailureClass {
    Succeeded,
    CompileError,
    TestFailure,
    StoreBoundExceeded,
}

/// Raw backend execution result containing both semantic artifacts and declared
/// non-semantic metadata (timestamps, worker host) that normalization strips.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RawCandidateBuildReceipt {
    pub backend: CandidateBuildBackend,
    pub candidate_revision: String,
    pub outputs: BTreeMap<String, String>,
    pub failure_class: BuildFailureClass,
    pub receipt_digest: String,
    /// Declared non-semantic metadata allowed to vary across independent backends.
    pub worker_host: String,
    /// Declared non-semantic execution timestamp allowed to vary across backends.
    pub completed_at_ms: u64,
}

/// Deliberate divergence fault injected into the right-hand build backend for
/// negative fail-closed verification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildDivergenceFault {
    None,
    CorruptOutputDigest,
    FlipFailureClass,
    CorruptCandidateRevision,
}

/// Result of comparing two independent build backends via `differential-execution-core`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CandidateBuildParityReport {
    pub seed: u64,
    pub left_backend: CandidateBuildBackend,
    pub right_backend: CandidateBuildBackend,
    pub case_identity: Identity,
    pub left_final_state: Identity,
    pub right_final_state: Identity,
    pub comparison: ComparisonReport,
    pub replay_artifact: ReplayArtifact,
}

fn derive_id(domain: &[u8], parts: &[&[u8]]) -> Result<Identity, String> {
    Identity::derive(domain, parts).map_err(|err| format!("differential identity error: {err:?}"))
}

/// Build a deterministic candidate build workload from `seed`.
#[must_use]
pub fn build_candidate_input(seed: u64) -> CandidateBuildInput {
    let mut rng = SimRng::new(seed ^ 0x4255_494C_4453_4545);
    let rev_hi = rng.next_u64();
    let rev_lo = rng.next_u64();
    let candidate_revision = format!("{rev_hi:016x}{rev_lo:016x}");
    let drv_count = usize::try_from((rng.next_u64() % 3).saturating_add(2)).unwrap_or(2);
    let mut drv_paths = Vec::with_capacity(drv_count);
    for idx in 0..drv_count {
        let h = rng.next_u64();
        drv_paths.push(format!("/nix/store/{h:016x}-kiln-unit-{idx}.drv"));
    }
    let fail_step_index = if rng.next_u64() % 4 == 0 {
        Some(0)
    } else {
        None
    };
    CandidateBuildInput {
        seed,
        candidate_revision,
        drv_paths,
        fail_step_index,
    }
}

/// Deterministically execute `input` on `backend`, attaching distinct non-semantic
/// worker metadata per backend while computing identical canonical semantic receipts
/// when `fault == BuildDivergenceFault::None`.
#[must_use]
pub fn execute_candidate_backend(
    backend: CandidateBuildBackend,
    input: &CandidateBuildInput,
    fault: BuildDivergenceFault,
) -> RawCandidateBuildReceipt {
    let mut outputs = BTreeMap::new();
    let mut failure_class = BuildFailureClass::Succeeded;

    for (idx, drv) in input.drv_paths.iter().enumerate() {
        if input.fail_step_index == Some(idx) {
            failure_class = BuildFailureClass::TestFailure;
            break;
        }
        let mut h = blake3::Hasher::new();
        h.update(b"kiln.candidate-output.v1\0");
        h.update(input.candidate_revision.as_bytes());
        h.update(b"\0");
        h.update(drv.as_bytes());
        outputs.insert(drv.clone(), h.finalize().to_hex().to_string());
    }

    let mut candidate_revision = input.candidate_revision.clone();
    match fault {
        BuildDivergenceFault::None => {}
        BuildDivergenceFault::CorruptOutputDigest => {
            if let Some((_, digest)) = outputs.iter_mut().next() {
                digest.push_str("-drift");
            } else {
                outputs.insert("spurious.drv".to_owned(), "deadbeef".to_owned());
            }
        }
        BuildDivergenceFault::FlipFailureClass => {
            failure_class = match failure_class {
                BuildFailureClass::Succeeded => BuildFailureClass::CompileError,
                BuildFailureClass::CompileError
                | BuildFailureClass::TestFailure
                | BuildFailureClass::StoreBoundExceeded => BuildFailureClass::Succeeded,
            };
        }
        BuildDivergenceFault::CorruptCandidateRevision => {
            candidate_revision = format!("{candidate_revision}-stale");
        }
    }

    let mut receipt_hasher = blake3::Hasher::new();
    receipt_hasher.update(b"kiln.candidate-receipt.v1\0");
    receipt_hasher.update(candidate_revision.as_bytes());
    receipt_hasher.update(b"\0");
    receipt_hasher.update(format!("{failure_class:?}").as_bytes());
    for (drv, digest) in &outputs {
        receipt_hasher.update(b"\0");
        receipt_hasher.update(drv.as_bytes());
        receipt_hasher.update(b"=");
        receipt_hasher.update(digest.as_bytes());
    }
    let receipt_digest = receipt_hasher.finalize().to_hex().to_string();

    // Non-semantic per-backend metadata intentionally differs across backends.
    let (worker_host, completed_at_ms) = match backend {
        CandidateBuildBackend::Lattice => ("lattice-worker-01".to_owned(), 1_795_000_000_111),
        CandidateBuildBackend::Hosted => ("hosted-runner-07".to_owned(), 1_795_000_004_222),
        CandidateBuildBackend::LocalNix => ("local-aspen3".to_owned(), 1_795_000_009_333),
    };

    RawCandidateBuildReceipt {
        backend,
        candidate_revision,
        outputs,
        failure_class,
        receipt_digest,
        worker_host,
        completed_at_ms,
    }
}

fn evaluate_candidate_pair(
    input: &CandidateBuildInput,
    left: &RawCandidateBuildReceipt,
    right: &RawCandidateBuildReceipt,
) -> Result<CandidateBuildParityReport, String> {
    let program = derive_id(BUILD_CASE_PROGRAM_TAG, &[b"candidate_build"])?;
    let arguments = derive_id(
        b"kiln-sim.candidate-args.v1",
        &[
            input.candidate_revision.as_bytes(),
            &input.seed.to_le_bytes(),
        ],
    )?;
    let initial_state = derive_id(
        b"kiln-sim.candidate-init.v1",
        &[&(input.drv_paths.len() as u64).to_le_bytes()],
    )?;
    let effects = derive_id(BUILD_CASE_EFFECTS_TAG, &[b"build_manifest_receipt"])?;
    let backend_cohort = derive_id(BUILD_BACKEND_COHORT_TAG, &[b"lattice-hosted-localnix"])?;
    let runtime_cohort = derive_id(BUILD_RUNTIME_COHORT_TAG, &[b"rust-1.97.1"])?;
    let resources = derive_id(
        b"kiln-sim.candidate-resources.v1",
        &[&(input.drv_paths.len() as u64).to_le_bytes()],
    )?;
    let adapter_contract = derive_id(BUILD_ADAPTER_CONTRACT_TAG, &[b"v1"])?;
    let normalization = derive_id(BUILD_NORMALIZATION_TAG, &[b"strip_worker_and_timestamp"])?;

    let case = admit_case(CaseDraft {
        program: Some(program),
        arguments: Some(arguments),
        initial_state: Some(initial_state),
        effects: Some(effects),
        backend_cohort: Some(backend_cohort),
        runtime_cohort: Some(runtime_cohort),
        resources: Some(resources),
        adapter_contract: Some(adapter_contract),
        normalization: Some(normalization),
    })
    .map_err(|err| format!("candidate diff admit_case failed: {err:?}"))?;

    let bounds = ObservationBounds::new(16, 4_096, 16)
        .map_err(|err| format!("candidate diff bounds failed: {err:?}"))?;

    let normalize = |receipt: &RawCandidateBuildReceipt| -> Result<_, String> {
        let canonical_json = serde_json::json!({
            "candidate_revision": receipt.candidate_revision,
            "failure_class": receipt.failure_class,
            "outputs": receipt.outputs,
            "receipt_digest": receipt.receipt_digest,
        });
        let encoded = serde_json::to_vec(&canonical_json)
            .map_err(|err| format!("canonical receipt encode failed: {err}"))?;
        let final_state = derive_id(b"kiln-sim.candidate-final.v1", &[&encoded])?;
        let schema = derive_id(BUILD_VALUE_SCHEMA_TAG, &[b"v1"])?;
        let event = SemanticEvent {
            class: derive_id(b"kiln-sim.candidate-ev-class.v1", &[b"build"])?,
            operation: derive_id(b"kiln-sim.candidate-ev-op.v1", &[b"receipt"])?,
            payload: derive_id(
                b"kiln-sim.candidate-ev-payload.v1",
                &[receipt.receipt_digest.as_bytes()],
            )?,
        };
        let resource = ResourceOutcome {
            class: derive_id(BUILD_RESOURCE_CLASS_TAG, &[b"outputs"])?,
            detail: derive_id(
                b"kiln-sim.candidate-res-detail.v1",
                &[
                    format!("{:?}", receipt.failure_class).as_bytes(),
                    &(receipt.outputs.len() as u64).to_le_bytes(),
                ],
            )?,
        };
        let trap = if receipt.failure_class == BuildFailureClass::Succeeded {
            OptionalOutcome::Absent
        } else {
            OptionalOutcome::Present(derive_id(
                b"kiln-sim.candidate-failure.v1",
                &[format!("{:?}", receipt.failure_class).as_bytes()],
            )?)
        };
        let obs = NormalizedObservation {
            case: case.identity(),
            profiles: ObservationProfiles::from(case.profiles()),
            backend_implementation: derive_id(
                b"kiln-sim.candidate-backend-impl.v1",
                &[receipt.backend.backend_id_bytes()],
            )?,
            adapter_implementation: derive_id(
                b"kiln-sim.candidate-adapter-impl.v1",
                &[receipt.backend.adapter_id_bytes()],
            )?,
            value: CanonicalValue {
                schema,
                bytes: encoded,
            },
            events: vec![event],
            trap,
            interrupt: OptionalOutcome::Absent,
            resource,
            final_state,
            set_metadata: vec![derive_id(
                b"kiln-sim.candidate-meta.v1",
                &[receipt.candidate_revision.as_bytes()],
            )?],
        };
        let admitted = admit_observation(&case, obs, bounds)
            .map_err(|err| format!("admit_observation failed: {err:?}"))?;
        Ok((admitted, final_state))
    };

    let (left_obs, left_final_state) = normalize(left)?;
    let (right_obs, right_final_state) = normalize(right)?;
    admit_independent_backends(Some(&left_obs), Some(&right_obs))
        .map_err(|err| format!("candidate diff independent backends failed: {err:?}"))?;

    let comparison = compare_pairwise(&left_obs, &right_obs);
    let profiles = case.profiles();
    let replay_context = ReplayContext {
        case: case.identity(),
        adapter_contract: profiles.adapter_contract,
        backend_cohort: profiles.backend_cohort,
        runtime_cohort: profiles.runtime_cohort,
        resources: profiles.resources,
        normalization: profiles.normalization,
        left_backend: left_obs.observation().backend_implementation,
        right_backend: right_obs.observation().backend_implementation,
    };
    let seed_entropy = derive_id(
        b"kiln-sim.candidate-replay-seed.v1",
        &[&input.seed.to_le_bytes()],
    )?;
    let replay_artifact = build_replay_artifact(
        replay_context,
        EntropyBinding::Declared(vec![seed_entropy]),
        &left_obs,
        &right_obs,
        comparison,
    )
    .map_err(|err| format!("build_replay_artifact failed: {err:?}"))?;
    validate_replay(&replay_artifact, replay_context)
        .map_err(|err| format!("validate_replay failed: {err:?}"))?;

    Ok(CandidateBuildParityReport {
        seed: input.seed,
        left_backend: left.backend,
        right_backend: right.backend,
        case_identity: case.identity(),
        left_final_state,
        right_final_state,
        comparison,
        replay_artifact,
    })
}

/// Run pairwise candidate execution differential parity between `left` and `right`
/// backends on the seeded exact-revision candidate derivation workload.
///
/// # Errors
/// Returns a diagnostic if admission, replay validation, or parity fails.
// r[impl kiln.eco.assurance.differential.build]
pub fn run_candidate_execution_differential_parity(
    seed: u64,
    left_backend: CandidateBuildBackend,
    right_backend: CandidateBuildBackend,
) -> Result<CandidateBuildParityReport, String> {
    let input = build_candidate_input(seed);
    let left = execute_candidate_backend(left_backend, &input, BuildDivergenceFault::None);
    let right = execute_candidate_backend(right_backend, &input, BuildDivergenceFault::None);
    let report = evaluate_candidate_pair(&input, &left, &right)?;
    if report.comparison.verdict != ComparisonVerdict::Agreement {
        return Err(format!(
            "candidate execution parity mismatch between {left_backend:?} and {right_backend:?}: {:?}",
            report.comparison.mismatch
        ));
    }
    Ok(report)
}

/// Negative verification: inject `fault` into `right_backend` and verify
/// `differential-execution-core` detects `ComparisonVerdict::Divergence`.
///
/// # Errors
/// Returns a diagnostic if differential admission or replay setup fails.
// r[impl kiln.eco.assurance.differential.build]
pub fn detect_candidate_execution_divergence(
    seed: u64,
    left_backend: CandidateBuildBackend,
    right_backend: CandidateBuildBackend,
    fault: BuildDivergenceFault,
) -> Result<bool, String> {
    let input = build_candidate_input(seed);
    let left = execute_candidate_backend(left_backend, &input, BuildDivergenceFault::None);
    let right = execute_candidate_backend(right_backend, &input, fault);
    let report = evaluate_candidate_pair(&input, &left, &right)?;
    Ok(report.comparison.verdict == ComparisonVerdict::Divergence
        && report.comparison.mismatch.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEEDS: [u64; 3] = [0x1001, 0x2002, 0x3003];

    // r[verify kiln.eco.assurance.differential]
    // r[verify kiln.eco.assurance.differential.build]
    #[test]
    fn lattice_hosted_and_local_nix_achieve_exact_normalized_candidate_parity() -> Result<(), String>
    {
        let pairs = [
            (
                CandidateBuildBackend::Lattice,
                CandidateBuildBackend::Hosted,
            ),
            (
                CandidateBuildBackend::Lattice,
                CandidateBuildBackend::LocalNix,
            ),
            (
                CandidateBuildBackend::Hosted,
                CandidateBuildBackend::LocalNix,
            ),
        ];
        for seed in SEEDS {
            for (left, right) in pairs {
                let report = run_candidate_execution_differential_parity(seed, left, right)?;
                assert_eq!(report.comparison.verdict, ComparisonVerdict::Agreement);
                assert_eq!(report.left_final_state, report.right_final_state);
                assert!(report.comparison.mismatch.is_none());
            }
        }
        Ok(())
    }

    // r[verify kiln.eco.assurance.differential.build]
    #[test]
    fn deliberate_candidate_build_divergence_is_detected_fail_closed() -> Result<(), String> {
        for fault in [
            BuildDivergenceFault::CorruptOutputDigest,
            BuildDivergenceFault::FlipFailureClass,
            BuildDivergenceFault::CorruptCandidateRevision,
        ] {
            let detected = detect_candidate_execution_divergence(
                0xBEEF_0001,
                CandidateBuildBackend::Lattice,
                CandidateBuildBackend::LocalNix,
                fault,
            )?;
            assert!(
                detected,
                "differential-execution-core must detect build divergence for {fault:?}"
            );
        }
        Ok(())
    }
}
