use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use kiln_core::build::{BuildEffectPlan, BuildEvaluationOutcome};
use kiln_core::types::{
    Alias, AttemptId, CandidateId, ContentId, EffectId, PipelineRevisionId, ProviderProfileId,
};
use kiln_provider_api::{BuildPort, PortFailure, PortResult};

use crate::{
    MantleAdapter, MantleAdapterLimits, MantleProcessOutput, MantleProfile, MantleRuntime,
    MantleRuntimeBinding, PINNED_MANTLE_EXECUTABLE_BLAKE3, PINNED_MANTLE_EXECUTABLE_PATH,
    ProcessInvocation,
};

const HEX_LEN: usize = 64;

fn cid(ch: char) -> ContentId {
    ContentId::from_blake3_hex(ch.to_string().repeat(HEX_LEN))
        .unwrap_or_else(|_| unreachable!())
}

fn fault_limits(max_in_flight: usize) -> MantleAdapterLimits {
    MantleAdapterLimits {
        max_required_products: 8,
        max_products: 8,
        max_logs: 8,
        max_metrics: 64,
        max_request_bytes: 1_048_576,
        max_result_bytes: 1_048_576,
        max_stderr_bytes: 65_536,
        max_log_bytes: 65_536,
        max_executable_bytes: 268_435_456,
        max_plan_bytes: 1_048_576,
        max_store_identity_bytes: 65_536,
        max_in_flight,
        stdin_max_bytes: 1,
        timeout_milliseconds: 30_000,
        poll_interval_milliseconds: 5,
        teardown_timeout_milliseconds: 1_000,
    }
}

fn fault_profile(max_in_flight: usize) -> MantleProfile {
    MantleProfile::pinned(
        ProviderProfileId::new("mantle-fault-v1").unwrap_or_else(|_| unreachable!()),
        MantleRuntimeBinding {
            executable_path: PathBuf::from(PINNED_MANTLE_EXECUTABLE_PATH),
            executable_identity: ContentId::from_blake3_hex(PINNED_MANTLE_EXECUTABLE_BLAKE3)
                .unwrap_or_else(|_| unreachable!()),
            plan_path: PathBuf::from("/etc/kiln/mantle-fault-plan.ncl"),
            plan_identity: cid('2'),
            policy_identity: cid('3'),
            store_prefix: PathBuf::from("/mantle/store"),
            store_path: PathBuf::from("/var/lib/kiln/mantle-store"),
            state_path: PathBuf::from("/var/lib/kiln/mantle-state"),
            store_identity_path: PathBuf::from("/var/lib/kiln/mantle-state/store-identity.json"),
            builder_identity: cid('4'),
            worker_identity: cid('5'),
            store_identity: cid('6'),
            bwrap_executable: None,
        },
        fault_limits(max_in_flight),
    )
    .unwrap_or_else(|_| unreachable!())
}

fn fault_plan(effect_id: &str) -> BuildEffectPlan {
    BuildEffectPlan {
        effect_id: EffectId::new(effect_id).unwrap_or_else(|_| unreachable!()),
        attempt_id: AttemptId::new("attempt-fault-1").unwrap_or_else(|_| unreachable!()),
        idempotency_key: cid('1'),
        candidate_id: CandidateId::new("candidate-fault").unwrap_or_else(|_| unreachable!()),
        pipeline_revision: PipelineRevisionId::new("pipeline-fault")
            .unwrap_or_else(|_| unreachable!()),
        plan_identity: cid('2'),
        policy_identity: cid('3'),
        provider_profile: ProviderProfileId::new("mantle-fault-v1")
            .unwrap_or_else(|_| unreachable!()),
        platform: Alias::new("x86_64-linux").unwrap_or_else(|_| unreachable!()),
        required_products: vec![Alias::new("binary").unwrap_or_else(|_| unreachable!())],
        constraints: None,
    }
}

fn valid_success_stdout() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "schema": "crunch-build-report-v1",
        "file": "/etc/kiln/mantle-fault-plan.ncl",
        "output_dir": "/var/lib/kiln/mantle-store",
        "state_dir": "/var/lib/kiln/mantle-state",
        "store_dir": "/mantle/store",
        "scheduler_policy": {
            "schema": "mantle-scheduling-policy-v1",
            "policy_id": "mantle-lazy-priority-v1",
            "preference_order": ["known-graph", "resource-fit", "locality-transfer"],
            "aged_after_epochs": 4,
            "protected_after_epochs": 8
        },
        "hermeticity_mode": "practical",
        "hermeticity_audit_events": [],
        "build_environment_reports": [],
        "finish_gates": [],
        "network_policy_reports": [],
        "workspace_reports": [],
        "action_result_reports": [],
        "native_dynamic_plans": [],
        "plan_output_bindings": [],
        "scheduler_priority_decisions": [],
        "overlay_base_generations": [],
        "store_layer_selections": [],
        "remote_telemetry_events": [],
        "frontend_artifact_attestations": [],
        "ast_grep_structural_evidence": [],
        "ast_grep_structural_evidence_diagnostics": [],
        "cargo_build_evidence": [],
        "cargo_build_evidence_diagnostics": [],
        "diagnostic_persistence_failures": [],
        "counts": {
            "succeeded_total": 1,
            "built_total": 1,
            "cached_total": 0,
            "failed_total": 0
        },
        "outcomes": [{
            "drv_key": "/mantle/store/fault.drv",
            "label": "fault",
            "cached": false,
            "log_file": "/var/lib/kiln/mantle-state/logs/fault.log",
            "outputs": [{
                "name": "binary",
                "path": "/var/lib/kiln/mantle-store/binary",
                "artifact_attestation": {
                    "logical_path": "/mantle/store/binary",
                    "path": "/var/lib/kiln/mantle-state/attestations/artifacts/binary.json"
                },
                "substitution": null,
                "cache_admission": null
            }]
        }],
        "failed": [],
        "fod_mismatches": []
    }))
    .unwrap_or_else(|_| unreachable!())
}

struct FaultRuntime {
    identities: RefCell<BTreeMap<PathBuf, ContentId>>,
    outputs: VecDeque<MantleProcessOutput>,
    run_count: usize,
    observed_cancel_flag: bool,
}

impl FaultRuntime {
    fn new(profile: &MantleProfile, outputs: Vec<MantleProcessOutput>) -> Self {
        let mut identities = BTreeMap::new();
        identities.insert(
            profile.runtime.executable_path.clone(),
            profile.runtime.executable_identity.clone(),
        );
        identities.insert(
            profile.runtime.plan_path.clone(),
            profile.runtime.plan_identity.clone(),
        );
        identities.insert(
            profile.runtime.store_identity_path.clone(),
            profile.runtime.store_identity.clone(),
        );
        Self {
            identities: RefCell::new(identities),
            outputs: outputs.into(),
            run_count: 0,
            observed_cancel_flag: false,
        }
    }

    fn drift_identity(&self, path: &Path, drifted: ContentId) {
        self.identities.borrow_mut().insert(path.to_path_buf(), drifted);
    }
}

impl MantleRuntime for FaultRuntime {
    fn file_identity(&self, path: &Path, _max_bytes: u64) -> PortResult<ContentId> {
        self.identities.borrow().get(path).cloned().ok_or_else(|| {
            PortFailure::Infrastructure(kiln_provider_api::InfrastructureFailure {
                code: "fault_missing_file".to_owned(),
                message: "file missing in fault runtime".to_owned(),
            })
        })
    }

    fn run(&mut self, _invocation: &ProcessInvocation) -> PortResult<MantleProcessOutput> {
        self.run_count = self.run_count.saturating_add(1);
        Ok(self
            .outputs
            .pop_front()
            .unwrap_or(MantleProcessOutput::Unknown))
    }

    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        cancellation: &AtomicBool,
    ) -> PortResult<MantleProcessOutput> {
        self.observed_cancel_flag = cancellation.load(Ordering::Acquire);
        self.run(invocation)
    }

    fn read_log(
        &self,
        _path: &Path,
        _offset: usize,
        _max_bytes: usize,
        _total_bound: usize,
    ) -> PortResult<(Vec<u8>, bool)> {
        Ok((Vec::new(), true))
    }
}

#[test]
fn fault_mid_build_kill_maps_to_unknown_and_enforces_in_flight_bound() {
    let profile = fault_profile(2);
    let runtime = FaultRuntime::new(
        &profile,
        vec![
            MantleProcessOutput::Unknown,
            MantleProcessOutput::Unknown,
            MantleProcessOutput::Unknown,
        ],
    );
    let mut adapter = MantleAdapter::new(profile, runtime).unwrap_or_else(|_| unreachable!());

    let obs1 = adapter
        .dispatch(&fault_plan("eff-kill-1"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(obs1.outcome, BuildEvaluationOutcome::Unknown);
    assert!(obs1.products.is_empty());

    let obs2 = adapter
        .dispatch(&fault_plan("eff-kill-2"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(obs2.outcome, BuildEvaluationOutcome::Unknown);

    // 3rd unknown build exceeds max_in_flight=2 and fails retryably without spawning
    let err = adapter.dispatch(&fault_plan("eff-kill-3"));
    assert!(matches!(
        err,
        Err(PortFailure::Retryable(ref failure)) if failure.code == "mantle_in_flight_bound"
    ));
    assert_eq!(adapter.runtime().run_count, 2);
}

#[test]
fn fault_timeout_cancellation_and_output_limit_map_deterministically() {
    let profile = fault_profile(4);
    let runtime = FaultRuntime::new(
        &profile,
        vec![
            MantleProcessOutput::TimedOut,
            MantleProcessOutput::Cancelled,
            MantleProcessOutput::OutputLimitExceeded,
        ],
    );
    let mut adapter = MantleAdapter::new(profile, runtime).unwrap_or_else(|_| unreachable!());

    let timed_out = adapter
        .dispatch(&fault_plan("eff-timeout"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(timed_out.outcome, BuildEvaluationOutcome::TimedOut);
    assert!(timed_out.products.is_empty());

    let cancel_flag = AtomicBool::new(true);
    let cancelled = adapter
        .dispatch_with_cancellation(&fault_plan("eff-cancel"), &cancel_flag)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(cancelled.outcome, BuildEvaluationOutcome::Cancelled);
    assert!(adapter.runtime().observed_cancel_flag);

    let limit_exceeded = adapter
        .dispatch(&fault_plan("eff-output-limit"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        limit_exceeded.outcome,
        BuildEvaluationOutcome::ProviderError
    );
}

#[test]
fn fault_truncated_and_corrupt_json_reports_become_provider_error() {
    let profile = fault_profile(4);
    let runtime = FaultRuntime::new(
        &profile,
        vec![
            MantleProcessOutput::Exited {
                process_status: Some(0),
                stdout: br#"{"schema":"crunch-build-report-v1","outputs":[{"#.to_vec(),
                stderr: Vec::new(),
            },
            MantleProcessOutput::Exited {
                process_status: Some(0),
                stdout: b"<<<not json>>>".to_vec(),
                stderr: Vec::new(),
            },
        ],
    );
    let mut adapter = MantleAdapter::new(profile, runtime).unwrap_or_else(|_| unreachable!());

    let truncated = adapter
        .dispatch(&fault_plan("eff-truncated"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(truncated.outcome, BuildEvaluationOutcome::ProviderError);
    assert!(truncated.products.is_empty());

    let corrupt = adapter
        .dispatch(&fault_plan("eff-corrupt"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(corrupt.outcome, BuildEvaluationOutcome::ProviderError);
    assert!(corrupt.products.is_empty());
}

#[test]
fn fault_mid_flight_executable_plan_and_store_identity_drift_block_spawn() {
    // 1. Executable identity drift mid-flight
    let profile_exe = fault_profile(4);
    let exe_path = profile_exe.runtime.executable_path.clone();
    let runtime_exe = FaultRuntime::new(&profile_exe, vec![MantleProcessOutput::Unknown]);
    let mut adapter_exe =
        MantleAdapter::new(profile_exe, runtime_exe).unwrap_or_else(|_| unreachable!());
    adapter_exe.runtime().drift_identity(&exe_path, cid('f'));
    let exe_err = adapter_exe.dispatch(&fault_plan("eff-drift-exe"));
    assert!(matches!(
        exe_err,
        Err(PortFailure::Domain(ref diag)) if diag.code == "mantle_executable_identity"
    ));
    assert_eq!(adapter_exe.runtime().run_count, 0);

    // 2. Plan identity drift mid-flight
    let profile_plan = fault_profile(4);
    let plan_path = profile_plan.runtime.plan_path.clone();
    let runtime_plan = FaultRuntime::new(&profile_plan, vec![MantleProcessOutput::Unknown]);
    let mut adapter_plan =
        MantleAdapter::new(profile_plan, runtime_plan).unwrap_or_else(|_| unreachable!());
    adapter_plan.runtime().drift_identity(&plan_path, cid('e'));
    let plan_err = adapter_plan.dispatch(&fault_plan("eff-drift-plan"));
    assert!(matches!(
        plan_err,
        Err(PortFailure::Domain(ref diag)) if diag.code == "mantle_plan_identity"
    ));
    assert_eq!(adapter_plan.runtime().run_count, 0);

    // 3. Store identity drift mid-flight
    let profile_store = fault_profile(4);
    let store_id_path = profile_store.runtime.store_identity_path.clone();
    let runtime_store = FaultRuntime::new(&profile_store, vec![MantleProcessOutput::Unknown]);
    let mut adapter_store =
        MantleAdapter::new(profile_store, runtime_store).unwrap_or_else(|_| unreachable!());
    adapter_store
        .runtime()
        .drift_identity(&store_id_path, cid('d'));
    let store_err = adapter_store.dispatch(&fault_plan("eff-drift-store"));
    assert!(matches!(
        store_err,
        Err(PortFailure::Domain(ref diag)) if diag.code == "mantle_store_identity"
    ));
    assert_eq!(adapter_store.runtime().run_count, 0);
}

#[test]
fn fault_replay_idempotency_after_failure_vs_success() {
    let profile = fault_profile(4);
    let runtime = FaultRuntime::new(
        &profile,
        vec![
            MantleProcessOutput::TimedOut,
            MantleProcessOutput::Exited {
                process_status: Some(0),
                stdout: valid_success_stdout(),
                stderr: Vec::new(),
            },
        ],
    );
    let mut adapter = MantleAdapter::new(profile, runtime).unwrap_or_else(|_| unreachable!());

    // 1. Failed effect replays deterministically without re-executing
    let failed_plan = fault_plan("eff-replay-fail");
    let first_fail = adapter
        .dispatch(&failed_plan)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(first_fail.outcome, BuildEvaluationOutcome::TimedOut);
    let second_fail = adapter
        .dispatch(&failed_plan)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(second_fail, first_fail);
    assert_eq!(
        adapter
            .reconcile(&failed_plan)
            .unwrap_or_else(|_| unreachable!()),
        first_fail
    );
    assert_eq!(adapter.runtime().run_count, 1);

    // 2. Fresh effect_id retries cleanly and succeeds; subsequent replay is idempotent
    let ok_plan = fault_plan("eff-replay-ok");
    let first_ok = adapter
        .dispatch(&ok_plan)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(first_ok.outcome, BuildEvaluationOutcome::Success);
    assert_eq!(first_ok.products.len(), 1);
    let second_ok = adapter
        .dispatch(&ok_plan)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(second_ok, first_ok);
    assert_eq!(adapter.runtime().run_count, 2);

    // 3. Mutated plan on same effect_id fails with conflict
    let mut mutated_plan = ok_plan;
    mutated_plan.candidate_id = CandidateId::new("candidate-mutated").unwrap_or_else(|_| unreachable!());
    let conflict = adapter.dispatch(&mutated_plan);
    assert!(matches!(
        conflict,
        Err(PortFailure::Domain(ref diag)) if diag.code == "mantle_build_conflict"
    ));
    assert_eq!(adapter.runtime().run_count, 2);
}
