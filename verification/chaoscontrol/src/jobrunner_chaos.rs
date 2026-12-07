//! Deterministic multi-seed ChaosControl harness exercising the real
//! [`kiln_web_service::jobrunner`] shell surfaces:
//! - [`plan_job_affected_slice`]: exact transitive affected-package narrowing,
//!   workspace-root invalidator full-rebuild escalation, deterministic BLAKE3
//!   slice identities, and fail-closed rejection of cyclic graphs and escaping
//!   paths.
//! - [`triage_failed_job`]: exhaustive failure classification across
//!   `InfraFlake`, `TimeoutOrOom`, `StaleBase`, `DeterministicRegression`, and
//!   `ToolingMisconfig`, strict [`MAX_AUTO_RETRIES`] budget enforcement, and
//!   escalation / repair-dispatch transitions.
//! - [`WorkerProfile::admit`] and [`load_profile`]: BLAKE3 profile identity
//!   verification and fail-closed admission checks (forbidden secret/reserved
//!   env vars, non-HTTPS service origin, token-in-repo confinement, traversal
//!   paths, out-of-bounds concurrency, all-zero base revision).

// r[impl kiln.assurance.chaoscontrol_real_shells]

use std::collections::BTreeMap;
use std::path::PathBuf;

use chaoscontrol_sdk::prelude::*;
use kiln_ci_core::failure_triage::{
    FailureClass, GateFailureReceipt, MAX_AUTO_RETRIES, RetryHistory,
};
use kiln_ci_core::monorepo::{BuildGraph, Package};
use kiln_ci_core::source::GitSnapshotLimits;
use kiln_types::{CandidateId, ContentId};
use kiln_web_service::worker::{
    JobSlicePlan, JobTriageAction, Step, WorkerProfile, load_profile, plan_job_affected_slice,
    triage_failed_job,
};
use serde_json::json;
use tempfile::TempDir;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

fn sample_build_graph() -> BuildGraph {
    BuildGraph {
        packages: vec![
            Package {
                id: "core".to_owned(),
                dir: "crates/core".to_owned(),
            },
            Package {
                id: "middle".to_owned(),
                dir: "crates/middle".to_owned(),
            },
            Package {
                id: "leaf-app".to_owned(),
                dir: "crates/leaf-app".to_owned(),
            },
            Package {
                id: "isolated".to_owned(),
                dir: "crates/isolated".to_owned(),
            },
        ],
        // `(dependent_dir, dependency_dir)`:
        // leaf-app -> middle -> core; isolated has no edges.
        edges: vec![
            ("crates/middle".to_owned(), "crates/core".to_owned()),
            ("crates/leaf-app".to_owned(), "crates/middle".to_owned()),
        ],
        roots_touching_all: vec![
            "Cargo.toml".to_owned(),
            "Cargo.lock".to_owned(),
            "flake.nix".to_owned(),
        ],
    }
}

fn cyclic_build_graph() -> BuildGraph {
    BuildGraph {
        packages: vec![
            Package {
                id: "pkg-a".to_owned(),
                dir: "crates/a".to_owned(),
            },
            Package {
                id: "pkg-b".to_owned(),
                dir: "crates/b".to_owned(),
            },
        ],
        edges: vec![
            ("crates/a".to_owned(), "crates/b".to_owned()),
            ("crates/b".to_owned(), "crates/a".to_owned()),
        ],
        roots_touching_all: vec!["Cargo.toml".to_owned()],
    }
}

fn make_valid_worker_profile() -> WorkerProfile {
    let source_repo_hex = blake3::hash(b"kiln-chaos-jobrunner-repo")
        .to_hex()
        .to_string();
    WorkerProfile {
        schema: "kiln.web-worker.v2".to_owned(),
        project_id: "kiln-ci".to_owned(),
        source_repository: source_repo_hex,
        repository_path: PathBuf::from("/var/lib/kiln/repo"),
        service_origin: "https://kiln.example.test".to_owned(),
        token_file: PathBuf::from("/run/secrets/kiln-worker.token"),
        tls_ca_path: PathBuf::from("/etc/ssl/certs/kiln-ca.pem"),
        work_root: PathBuf::from("/var/tmp/kiln-work"),
        snapshot_limits: GitSnapshotLimits {
            max_entries: 16_384,
            max_path_bytes: 512,
            max_file_bytes: 8 * 1024 * 1024,
            max_total_bytes: 64 * 1024 * 1024,
        },
        command_timeout_ms: 60_000,
        maximum_output_bytes: 1_048_576,
        teardown_timeout_ms: 5_000,
        poll_interval_ms: 1_000,
        http_timeout_ms: 10_000,
        lookup_timeout_ms: 5_000,
        maximum_response_bytes: 65_536,
        maximum_artifact_bytes: 4 * 1024 * 1024,
        maximum_total_artifact_bytes: 16 * 1024 * 1024,
        maximum_artifacts: 16,
        execution: None,
        heartbeat: None,
        untrusted_capable: false,
        build_graph: Some(sample_build_graph()),
        changed_paths: vec!["crates/isolated/src/lib.rs".to_owned()],
        base_revision: Some("1111111111111111111111111111111111111111".to_owned()),
        max_step_concurrency: Some(4),
        state_dir: Some(PathBuf::from("/var/lib/kiln-state")),
        fleet_origin: Some("https://fleet.example.test".to_owned()),
        mneme_memories: Vec::new(),
        steps: vec![Step {
            node_id: "check".to_owned(),
            program: PathBuf::from("/run/current-system/sw/bin/cargo"),
            argv: vec!["test".to_owned()],
            environment: BTreeMap::from([("RUST_LOG".to_owned(), "info".to_owned())]),
            artifacts: vec![PathBuf::from("report.json")],
            reports: Vec::new(),
            cache: None,
            depends_on: Vec::new(),
            target_id: Some("isolated".to_owned()),
            effect: None,
            retry_limit: 1,
        }],
    }
}

/// Evaluate retry budget invariant on a [`JobTriageAction`]:
/// `AutoRetry` must ALWAYS satisfy `1 <= attempt_number <= effective_budget`
/// where `effective_budget = min(history.max_auto_retries, MAX_AUTO_RETRIES)`,
/// and `prior_attempts >= effective_budget` must NEVER produce `AutoRetry`.
#[must_use]
pub fn check_triage_retry_budget_invariant(
    action: &JobTriageAction,
    history: &RetryHistory,
) -> bool {
    let effective_budget = history.max_auto_retries.min(MAX_AUTO_RETRIES);
    match action {
        JobTriageAction::AutoRetry { attempt_number, .. } => {
            history.prior_attempts < effective_budget
                && *attempt_number == history.prior_attempts.saturating_add(1)
                && *attempt_number <= MAX_AUTO_RETRIES
        }
        JobTriageAction::AutoRebase { spec } => spec.failure_class == FailureClass::StaleBase,
        JobTriageAction::DispatchRepairWork(_) => true,
        JobTriageAction::Escalate { spec, .. } => {
            spec.failure_class == FailureClass::InfraFlake
                && history.prior_attempts >= effective_budget
        }
    }
}

fn record_triage_budget_check(
    action: &JobTriageAction,
    history: &RetryHistory,
    oracle: &mut AssertionOracle,
) -> bool {
    let ok = check_triage_retry_budget_invariant(action, history);
    cc_assert_always!(
        ok,
        "kiln.jobrunner.triage_retry_budget_strictly_bounded",
        &json!({
            "kind": action.kind_label(),
            "prior_attempts": history.prior_attempts,
            "max_auto_retries": history.max_auto_retries,
        })
    );
    oracle.record(
        "kiln.jobrunner.triage_retry_budget_strictly_bounded",
        PropertyKind::Always,
        ok,
    );
    ok
}

fn exercise_affected_slice(
    graph: &BuildGraph,
    entropy: &mut dyn ChaosEntropy,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> (bool, bool, bool) {
    let mut saw_scoped = false;
    let mut saw_full_rebuild = false;
    let mut saw_fail_closed = false;

    match entropy.choose(5) {
        0 => {
            // Core change transitively affects core, middle, leaf-app, NEVER isolated.
            let res = plan_job_affected_slice(graph, ["crates/core/src/lib.rs"]);
            let ok = match &res {
                Ok(plan @ JobSlicePlan::Scoped { targets, .. }) => {
                    targets.contains("core")
                        && targets.contains("middle")
                        && targets.contains("leaf-app")
                        && !plan.allows_target("isolated")
                        && plan
                            .metadata_entries()
                            .first()
                            .is_some_and(|(_, mode)| mode == "scoped")
                }
                _ => false,
            };
            cc_assert_always!(
                ok,
                "kiln.jobrunner.slice_transitive_closure_exact",
                &json!({ "ok": ok })
            );
            oracle.record(
                "kiln.jobrunner.slice_transitive_closure_exact",
                PropertyKind::Always,
                ok,
            );
            if let Ok(plan) = res {
                hasher.update(plan.slice_identity().as_str().as_bytes());
                saw_scoped = ok;
            }
        }
        1 => {
            // Isolated change only includes isolated; core/middle/leaf-app excluded.
            let res = plan_job_affected_slice(graph, ["crates/isolated/src/lib.rs"]);
            let ok = match &res {
                Ok(plan @ JobSlicePlan::Scoped { targets, .. }) => {
                    targets.len() == 1
                        && plan.allows_target("isolated")
                        && !plan.allows_target("core")
                        && !plan.allows_target("middle")
                        && !plan.allows_target("leaf-app")
                }
                _ => false,
            };
            cc_assert_always!(
                ok,
                "kiln.jobrunner.slice_isolated_narrows_strictly",
                &json!({ "ok": ok })
            );
            oracle.record(
                "kiln.jobrunner.slice_isolated_narrows_strictly",
                PropertyKind::Always,
                ok,
            );
            if let Ok(plan) = res {
                hasher.update(plan.slice_identity().as_str().as_bytes());
                saw_scoped = ok;
            }
        }
        2 => {
            // Root invalidator (`Cargo.toml` / `flake.nix`) MUST escalate to FullRebuild.
            let root_file = if entropy.choose(2) == 0 {
                "Cargo.toml"
            } else {
                "flake.nix"
            };
            let res = plan_job_affected_slice(graph, [root_file]);
            let ok = match &res {
                Ok(plan @ JobSlicePlan::FullRebuild { .. }) => {
                    plan.allows_target("core")
                        && plan.allows_target("isolated")
                        && plan
                            .metadata_entries()
                            .first()
                            .is_some_and(|(_, mode)| mode == "full_rebuild")
                }
                _ => false,
            };
            cc_assert_always!(
                ok,
                "kiln.jobrunner.slice_root_invalidator_escalates_full_rebuild",
                &json!({ "root_file": root_file, "ok": ok })
            );
            oracle.record(
                "kiln.jobrunner.slice_root_invalidator_escalates_full_rebuild",
                PropertyKind::Always,
                ok,
            );
            if let Ok(plan) = res {
                hasher.update(plan.slice_identity().as_str().as_bytes());
                saw_full_rebuild = ok;
            }
        }
        3 => {
            // Escaping / absolute / NUL paths MUST fail closed.
            let bad_paths = ["../outside/secret.rs", "/etc/passwd", "crates/core/\0bad.rs"];
            let idx = entropy.choose(bad_paths.len());
            let bad = bad_paths.get(idx).copied().unwrap_or("../outside/secret.rs");
            let rejected = plan_job_affected_slice(graph, [bad]).is_err();
            cc_assert_always!(
                rejected,
                "kiln.jobrunner.slice_escaping_path_rejected",
                &json!({ "rejected": rejected })
            );
            oracle.record(
                "kiln.jobrunner.slice_escaping_path_rejected",
                PropertyKind::Always,
                rejected,
            );
            saw_fail_closed = rejected;
            hasher.update(&[u8::from(rejected)]);
        }
        _ => {
            // Cyclic build graph MUST fail closed.
            let cyclic = cyclic_build_graph();
            let rejected = plan_job_affected_slice(&cyclic, ["crates/a/src/lib.rs"]).is_err();
            cc_assert_always!(
                rejected,
                "kiln.jobrunner.slice_cyclic_graph_rejected",
                &json!({ "rejected": rejected })
            );
            oracle.record(
                "kiln.jobrunner.slice_cyclic_graph_rejected",
                PropertyKind::Always,
                rejected,
            );
            saw_fail_closed = rejected;
            hasher.update(&[u8::from(rejected)]);
        }
    }

    (saw_scoped, saw_full_rebuild, saw_fail_closed)
}

fn exercise_failure_triage(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> (bool, bool, bool, bool) {
    let mut saw_retry = false;
    let mut saw_escalate = false;
    let mut saw_rebase = false;
    let mut saw_repair = false;

    let stack_hex = blake3::hash(format!("jobrunner-stack:{step}").as_bytes())
        .to_hex()
        .to_string();
    let Ok(stack_identity) = ContentId::from_blake3_hex(&stack_hex) else {
        return (false, false, false, false);
    };
    let Ok(candidate_id) = CandidateId::new(format!("cand-jr-{step:04}")) else {
        return (false, false, false, false);
    };

    let scenario = entropy.choose(6);
    let (receipt, stderr, history) = match scenario {
        0 => (
            // InfraFlake within retry budget -> AutoRetry
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "cargo-test".to_owned(),
                target_unit: "crates/kiln-web-service".to_owned(),
                exit_code: Some(1),
                timed_out: false,
                oom_killed: false,
                base_moved: false,
                command: "cargo test -p kiln-web-service".to_owned(),
            },
            "connection reset by peer while fetching remote cache",
            RetryHistory {
                prior_attempts: u8::try_from(entropy.choose(usize::from(MAX_AUTO_RETRIES)))
                    .unwrap_or(0),
                max_auto_retries: MAX_AUTO_RETRIES.saturating_add(5), // intentionally oversized to test clamp!
                previously_passed_on_same_snapshot: true,
            },
        ),
        1 => (
            // InfraFlake with exhausted retry budget -> Escalate
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "cargo-test".to_owned(),
                target_unit: "crates/kiln-web-service".to_owned(),
                exit_code: Some(1),
                timed_out: false,
                oom_killed: false,
                base_moved: false,
                command: "cargo test -p kiln-web-service".to_owned(),
            },
            "temporary failure in name resolution",
            RetryHistory {
                prior_attempts: MAX_AUTO_RETRIES,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: true,
            },
        ),
        2 => (
            // StaleBase -> AutoRebase
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "merge-gate".to_owned(),
                target_unit: "crates/kiln-ci-core".to_owned(),
                exit_code: Some(1),
                timed_out: false,
                oom_killed: false,
                base_moved: true,
                command: "cargo check --workspace".to_owned(),
            },
            "non-fast-forward base moved",
            RetryHistory {
                prior_attempts: 0,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: false,
            },
        ),
        3 => (
            // TimeoutOrOom with oom_killed=true -> DispatchRepairWork (never retries OOM!)
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "cargo-build".to_owned(),
                target_unit: "crates/kiln-implementer".to_owned(),
                exit_code: Some(137),
                timed_out: false,
                oom_killed: true,
                base_moved: false,
                command: "cargo build -p kiln-implementer".to_owned(),
            },
            "signal: 9, SIGKILL: out of memory",
            RetryHistory {
                prior_attempts: 0,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: false,
            },
        ),
        4 => (
            // ToolingMisconfig (exit 127) -> DispatchRepairWork
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "lint".to_owned(),
                target_unit: "crates/kiln-review-core".to_owned(),
                exit_code: Some(127),
                timed_out: false,
                oom_killed: false,
                base_moved: false,
                command: "cargo clippy -p kiln-review-core".to_owned(),
            },
            "command not found: clippy-driver",
            RetryHistory {
                prior_attempts: 0,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: false,
            },
        ),
        _ => (
            // DeterministicRegression -> DispatchRepairWork
            GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "unit-tests".to_owned(),
                target_unit: "crates/kiln-ci-core".to_owned(),
                exit_code: Some(101),
                timed_out: false,
                oom_killed: false,
                base_moved: false,
                command: "cargo test -p kiln-ci-core".to_owned(),
            },
            "assertion `left == right` failed: expected 42, got 0",
            RetryHistory {
                prior_attempts: 0,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: false,
            },
        ),
    };

    if let Ok(action) = triage_failed_job(&receipt, stderr, &history) {
        let _ = record_triage_budget_check(&action, &history, oracle);
        match &action {
            JobTriageAction::AutoRetry { .. } => saw_retry = true,
            JobTriageAction::AutoRebase { .. } => saw_rebase = true,
            JobTriageAction::DispatchRepairWork(_) => saw_repair = true,
            JobTriageAction::Escalate { .. } => saw_escalate = true,
        }
        hasher.update(action.kind_label().as_bytes());
        hasher.update(action.spec().triage_identity.as_str().as_bytes());
    }

    (saw_retry, saw_escalate, saw_rebase, saw_repair)
}

fn exercise_worker_profile_admission(
    entropy: &mut dyn ChaosEntropy,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> (bool, bool) {
    let mut profile = make_valid_worker_profile();

    // Baseline valid profile MUST admit cleanly and pass BLAKE3-verified load_profile.
    let valid_admitted = profile.admit().is_ok();
    let mut load_verified = false;
    let mut tampered_rejected = false;
    if let Ok(dir) = TempDir::new()
        && let Ok(bytes) = serde_json::to_vec(&profile)
    {
        let path = dir.path().join("worker-profile.json");
        if std::fs::write(&path, &bytes).is_ok() {
            let exact_id = blake3::hash(&bytes).to_hex().to_string();
            load_verified = load_profile(&path, &exact_id).is_ok();
            let tampered_id = blake3::hash(b"tampered-profile-identity")
                .to_hex()
                .to_string();
            tampered_rejected = load_profile(&path, &tampered_id).is_err();
        }
    }

    let baseline_ok = valid_admitted && load_verified && tampered_rejected;
    cc_assert_always!(
        baseline_ok,
        "kiln.jobrunner.worker_profile_identity_verified_and_tamper_rejected",
        &json!({
            "valid_admitted": valid_admitted,
            "load_verified": load_verified,
            "tampered_rejected": tampered_rejected,
        })
    );
    oracle.record(
        "kiln.jobrunner.worker_profile_identity_verified_and_tamper_rejected",
        PropertyKind::Always,
        baseline_ok,
    );

    // Inject one adversarial policy fault and prove WorkerProfile::admit() fails closed.
    let fault_tag = match entropy.choose(7) {
        0 => {
            profile.service_origin = "http://kiln.example.test".to_owned();
            "non_https_origin"
        }
        1 => {
            profile.token_file = PathBuf::from("/var/lib/kiln/repo/secret.token");
            "token_inside_repo"
        }
        2 => {
            profile.work_root = PathBuf::from("/var/tmp/../escape");
            "parent_traversal_work_root"
        }
        3 => {
            profile.max_step_concurrency = Some(0);
            "zero_concurrency"
        }
        4 => {
            profile.base_revision = Some("0000000000000000000000000000000000000000".to_owned());
            "all_zero_base_rev"
        }
        5 => {
            if let Some(step) = profile.steps.first_mut() {
                step.environment
                    .insert("KILN_SECRET_TOKEN".to_owned(), "leak".to_owned());
            }
            "forbidden_secret_env"
        }
        _ => {
            if let Some(step) = profile.steps.first_mut() {
                step.program = PathBuf::from("/var/lib/kiln/repo/evil.sh");
            }
            "program_inside_repo"
        }
    };

    let fault_rejected = profile.admit().is_err();
    cc_assert_always!(
        fault_rejected,
        "kiln.jobrunner.worker_profile_adversarial_mutation_rejected",
        &json!({ "fault": fault_tag, "rejected": fault_rejected })
    );
    oracle.record(
        "kiln.jobrunner.worker_profile_adversarial_mutation_rejected",
        PropertyKind::Always,
        fault_rejected,
    );

    hasher.update(fault_tag.as_bytes());
    hasher.update(&[u8::from(baseline_ok), u8::from(fault_rejected)]);
    (baseline_ok, fault_rejected)
}

/// Run the deterministic multi-seed [`kiln_web_service::jobrunner`] chaos harness.
pub fn run_jobrunner_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let bounded_steps = steps.clamp(24, 96);
    let graph = sample_build_graph();

    let mut saw_scoped = false;
    let mut saw_full_rebuild = false;
    let mut saw_slice_fail_closed = false;
    let mut saw_retry = false;
    let mut saw_escalate = false;
    let mut saw_rebase = false;
    let mut saw_repair = false;
    let mut saw_profile_verified = false;
    let mut saw_profile_fault_rejected = false;

    for step in 0..bounded_steps {
        match entropy.choose(3) {
            0 => {
                let (s, f, fc) = exercise_affected_slice(&graph, entropy, oracle, &mut hasher);
                saw_scoped |= s;
                saw_full_rebuild |= f;
                saw_slice_fail_closed |= fc;
            }
            1 => {
                let (r, e, rb, rep) = exercise_failure_triage(entropy, step, oracle, &mut hasher);
                saw_retry |= r;
                saw_escalate |= e;
                saw_rebase |= rb;
                saw_repair |= rep;
            }
            _ => {
                let (v, fr) = exercise_worker_profile_admission(entropy, oracle, &mut hasher);
                saw_profile_verified |= v;
                saw_profile_fault_rejected |= fr;
            }
        }
    }

    cc_assert_sometimes!(
        saw_scoped && saw_full_rebuild && saw_slice_fail_closed,
        "kiln.jobrunner.affected_slice_all_modes_exercised",
        &json!({
            "scoped": saw_scoped,
            "full_rebuild": saw_full_rebuild,
            "fail_closed": saw_slice_fail_closed,
        })
    );
    oracle.record(
        "kiln.jobrunner.affected_slice_all_modes_exercised",
        PropertyKind::Sometimes,
        saw_scoped && saw_full_rebuild && saw_slice_fail_closed,
    );

    cc_assert_sometimes!(
        saw_retry && saw_escalate && saw_rebase && saw_repair,
        "kiln.jobrunner.failure_triage_all_actions_exercised",
        &json!({
            "retry": saw_retry,
            "escalate": saw_escalate,
            "rebase": saw_rebase,
            "repair": saw_repair,
        })
    );
    oracle.record(
        "kiln.jobrunner.failure_triage_all_actions_exercised",
        PropertyKind::Sometimes,
        saw_retry && saw_escalate && saw_rebase && saw_repair,
    );

    cc_assert_sometimes!(
        saw_profile_verified && saw_profile_fault_rejected,
        "kiln.jobrunner.worker_profile_admission_exercised",
        &json!({
            "verified": saw_profile_verified,
            "fault_rejected": saw_profile_fault_rejected,
        })
    );
    oracle.record(
        "kiln.jobrunner.worker_profile_admission_exercised",
        PropertyKind::Sometimes,
        saw_profile_verified && saw_profile_fault_rejected,
    );

    cc_assert_reachable!(
        "kiln.jobrunner.harness_completed",
        &json!({ "steps": bounded_steps })
    );
    oracle.record(
        "kiln.jobrunner.harness_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), bounded_steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeededEntropy;

    // r[verify kiln.assurance.chaoscontrol_real_shells]
    #[test]
    fn jobrunner_chaos_replays_deterministically_across_seeds() {
        let mut oracle_a = AssertionOracle::new();
        let mut oracle_b = AssertionOracle::new();
        for seed in 1_u64..=8 {
            let mut e1 = SeededEntropy::new(seed ^ 0x10B0_0001);
            let mut e2 = SeededEntropy::new(seed ^ 0x10B0_0001);
            let (d1, s1) = run_jobrunner_chaos(&mut e1, 64, &mut oracle_a);
            let (d2, s2) = run_jobrunner_chaos(&mut e2, 64, &mut oracle_b);
            assert_eq!(d1, d2);
            assert_eq!(s1, s2);
        }
        assert!(
            oracle_a.unsatisfied().is_empty(),
            "unsatisfied jobrunner properties: {:?}",
            oracle_a.unsatisfied()
        );
        assert_eq!(oracle_a.tallies(), oracle_b.tallies());
    }

    // r[verify kiln.assurance.chaoscontrol_real_shells.scenario]
    #[test]
    fn jobrunner_negative_retry_budget_overrun_fails_closed() {
        let stack_hex = blake3::hash(b"neg-jr-stack").to_hex().to_string();
        let stack_id = ContentId::from_blake3_hex(&stack_hex);
        let cand_id = CandidateId::new("cand-neg-01");
        assert!(stack_id.is_ok() && cand_id.is_ok());
        if let (Ok(stack_identity), Ok(candidate_id)) = (stack_id, cand_id) {
            let receipt = GateFailureReceipt {
                candidate_id,
                stack_identity,
                gate_id: "cargo-test".to_owned(),
                target_unit: "crates/kiln-web-service".to_owned(),
                exit_code: Some(1),
                timed_out: false,
                oom_killed: false,
                base_moved: false,
                command: "cargo test".to_owned(),
            };
            let exhausted_history = RetryHistory {
                prior_attempts: MAX_AUTO_RETRIES,
                max_auto_retries: MAX_AUTO_RETRIES,
                previously_passed_on_same_snapshot: true,
            };
            let real_action = triage_failed_job(&receipt, "connection reset", &exhausted_history);
            assert!(real_action.is_ok());
            if let Ok(action) = real_action {
                // Inject a synthetic bug: an AutoRetry action exceeding MAX_AUTO_RETRIES.
                let bogus_retry = JobTriageAction::AutoRetry {
                    attempt_number: MAX_AUTO_RETRIES.saturating_add(1),
                    spec: action.spec().clone(),
                };
                let mut oracle = AssertionOracle::new();
                let ok = record_triage_budget_check(&bogus_retry, &exhausted_history, &mut oracle);
                assert!(!ok, "over-budget AutoRetry must fail oracle check");
                assert!(
                    oracle
                        .unsatisfied()
                        .iter()
                        .any(|n| n == "kiln.jobrunner.triage_retry_budget_strictly_bounded")
                );
            }
        }
    }
}
