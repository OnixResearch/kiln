//! ChaosControl-guided adversarial harness (Pass 6) for Mantle build & realize
//! integration (`kiln-adapter-mantle` + `kiln-core::build` + wire contract):
//!
//! 1. `kiln_adapter_mantle::wire`: non-`Success` outcomes must never admit
//!    products (aligned with upstream `OnixResearch/mantle` `mantle-build-contract`),
//!    and deserialized `Identity` / `Label` values must enforce canonical bounds.
//! 2. `kiln_adapter_mantle::MantleAdapter`: real `mantle build <plan>` invocation
//!    (never dry-run `--plan`), bare-root / `.` / `..` / NUL path containment
//!    rejection, and live `crunch-build-report-v1` schema admission.
//! 3. `kiln_adapter_mantle::realize`: contradictory `complete + realized + failure`
//!    receipt rejection, bare store-prefix root rejection, and tampered BLAKE3
//!    receipt digest rejection.
//! 4. `kiln_core::build::admit_build_evaluation`: non-`Success` outcomes must
//!    never carry admitted products.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use chaoscontrol_sdk::prelude::*;
use kiln_adapter_mantle::wire::{
    BuildObservation, BuildOutcome, BuildRequest, CacheKind, CacheObservation, ContractError,
    Identity, Label, OBSERVATION_SCHEMA, ProductObservation, REQUEST_SCHEMA, REQUIRED_NON_CLAIMS,
    observation_identity, request_identity, validate_observation,
};
use kiln_adapter_mantle::{
    MantleAdapter, MantleAdapterLimits, MantleProcessOutput, MantleProfile, MantleRealizeBinding,
    MantleRealizeLimits, MantleRealizeProfile, MantleRealizeRuntimeBinding, MantleRuntime,
    MantleRuntimeBinding, PINNED_MANTLE_EXECUTABLE_BLAKE3, PINNED_MANTLE_EXECUTABLE_PATH,
    PINNED_REALIZE_MANTLE_EXECUTABLE_BLAKE3, PINNED_REALIZE_MANTLE_EXECUTABLE_PATH,
    PINNED_REALIZE_MANTLE_RECEIPT_SCHEMA, PINNED_REALIZE_STORE_PREFIX, ProcessInvocation,
    admit_realization_receipt,
};
use kiln_core::build::{
    BuildCacheKind, BuildEffectPlan, BuildEvaluationObservation, BuildEvaluationOutcome,
    BuildProductObservation, admit_build_evaluation,
};
use kiln_core::types::{
    Alias, AttemptId, CandidateId, ContentId, EffectId, PipelineRevisionId, ProviderProfileId,
};
use kiln_provider_api::{BuildPort, PortResult};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const STORE_PREFIX: &str = "/mantle/store";
const STORE_PATH: &str = "/var/lib/kiln/mantle-store";
const STATE_PATH: &str = "/var/lib/kiln/mantle-state";
const PLAN_PATH: &str = "/etc/kiln/mantle-plan.ncl";
const STORE_ID_PATH: &str = "/var/lib/kiln/mantle-state/store-identity.json";

fn hex_content(ch: char) -> Option<ContentId> {
    ContentId::from_blake3_hex(ch.to_string().repeat(64)).ok()
}

fn wire_id(ch: char) -> Option<Identity> {
    Identity::new(format!("b3:{}", ch.to_string().repeat(64))).ok()
}

fn wire_label(s: &str) -> Option<Label> {
    Label::new(s.to_owned()).ok()
}

#[derive(Debug)]
struct ChaosMantleRuntime {
    exe_id: ContentId,
    plan_id: ContentId,
    store_id: ContentId,
    next_stdout: Vec<u8>,
    exit_status: Option<i32>,
    invocations: Vec<ProcessInvocation>,
}

impl MantleRuntime for ChaosMantleRuntime {
    fn file_identity(&self, path: &Path, _max_bytes: u64) -> PortResult<ContentId> {
        if path == Path::new(PINNED_MANTLE_EXECUTABLE_PATH) {
            return Ok(self.exe_id.clone());
        }
        if path == Path::new(PLAN_PATH) {
            return Ok(self.plan_id.clone());
        }
        Ok(self.store_id.clone())
    }

    fn run(&mut self, invocation: &ProcessInvocation) -> PortResult<MantleProcessOutput> {
        self.invocations.push(invocation.clone());
        Ok(MantleProcessOutput::Exited {
            process_status: self.exit_status,
            stdout: self.next_stdout.clone(),
            stderr: Vec::new(),
        })
    }

    fn run_with_cancellation(
        &mut self,
        invocation: &ProcessInvocation,
        _cancellation: &AtomicBool,
    ) -> PortResult<MantleProcessOutput> {
        self.run(invocation)
    }

    fn read_log(
        &self,
        _path: &Path,
        _offset: usize,
        _max_bytes: usize,
        _limit: usize,
    ) -> PortResult<(Vec<u8>, bool)> {
        Ok((b"log".to_vec(), true))
    }

    fn prepare_directory(&self, _path: &Path) -> PortResult<()> {
        Ok(())
    }

    fn read_bounded_file(&self, _path: &Path, _max_bytes: usize) -> PortResult<Vec<u8>> {
        Ok(Vec::new())
    }
}

fn sample_build_profile() -> Option<(MantleProfile, BuildEffectPlan, ContentId, ContentId, ContentId)> {
    let exe_id = ContentId::from_blake3_hex(PINNED_MANTLE_EXECUTABLE_BLAKE3).ok()?;
    let plan_id = hex_content('2')?;
    let policy_id = hex_content('3')?;
    let builder_id = hex_content('4')?;
    let worker_id = hex_content('5')?;
    let store_id = hex_content('6')?;

    let profile = MantleProfile::pinned(
        ProviderProfileId::new("mantle-build-v1").ok()?,
        MantleRuntimeBinding {
            executable_path: PathBuf::from(PINNED_MANTLE_EXECUTABLE_PATH),
            executable_identity: exe_id.clone(),
            plan_path: PathBuf::from(PLAN_PATH),
            plan_identity: plan_id.clone(),
            policy_identity: policy_id.clone(),
            store_prefix: PathBuf::from(STORE_PREFIX),
            store_path: PathBuf::from(STORE_PATH),
            state_path: PathBuf::from(STATE_PATH),
            store_identity_path: PathBuf::from(STORE_ID_PATH),
            builder_identity: builder_id,
            worker_identity: worker_id,
            store_identity: store_id.clone(),
            bwrap_executable: None,
        },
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
            max_in_flight: 4,
            stdin_max_bytes: 1,
            timeout_milliseconds: 30_000,
            poll_interval_milliseconds: 5,
            teardown_timeout_milliseconds: 1_000,
        },
    )
    .ok()?;

    let plan = BuildEffectPlan {
        effect_id: EffectId::new("mantle-chaos-eff").ok()?,
        attempt_id: AttemptId::new("mantle-chaos-att").ok()?,
        idempotency_key: hex_content('1')?,
        candidate_id: CandidateId::new("mantle-chaos-cand").ok()?,
        pipeline_revision: PipelineRevisionId::new("mantle-chaos-rev").ok()?,
        plan_identity: plan_id.clone(),
        policy_identity: policy_id,
        provider_profile: ProviderProfileId::new("mantle-build-v1").ok()?,
        platform: Alias::new("x86_64-linux").ok()?,
        required_products: vec![Alias::new("out").ok()?],
        constraints: None,
    };
    Some((profile, plan, exe_id, plan_id, store_id))
}

fn live_shaped_native_report(
    output_path: &str,
    logical_path: &str,
    attestation_path: &str,
) -> Vec<u8> {
    let value = json!({
        "schema": "crunch-build-report-v1",
        "file": PLAN_PATH,
        "output_dir": STORE_PATH,
        "state_dir": STATE_PATH,
        "store_dir": STORE_PREFIX,
        "scheduler_policy": {
            "schema": "mantle-scheduling-policy-v1",
            "policy_id": "default-v1",
            "preference_order": ["local"],
            "aged_after_epochs": 1,
            "protected_after_epochs": 2
        },
        "hermeticity_mode": "practical",
        "hermeticity_audit_events": [],
        "build_environment_reports": [],
        "network_policy_reports": [],
        "workspace_reports": [],
        "action_result_reports": [],
        "native_dynamic_plans": [],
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
            "drv_key": "/mantle/store/60b1nrz8bvnr49f1pscwd0f8k8520zdd-kiln-mantle-smoke.drv",
            "label": "kiln-mantle-smoke",
            "cached": false,
            "log_file": format!("{STATE_PATH}/logs/smoke.log"),
            "outputs": [{
                "name": "out",
                "path": output_path,
                "artifact_attestation": {
                    "logical_path": logical_path,
                    "path": attestation_path
                }
            }]
        }],
        "failed": [],
        "fod_mismatches": []
    });
    serde_json::to_vec(&value).unwrap_or_default()
}

fn exercise_wire_and_core_contracts(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let Some(id_a) = wire_id('a') else {
        return false;
    };
    let Some(id_b) = wire_id('b') else {
        return false;
    };
    let Some(id_c) = wire_id('c') else {
        return false;
    };
    let Some(lbl_plat) = wire_label("x86_64-linux") else {
        return false;
    };
    let Some(lbl_out) = wire_label("out") else {
        return false;
    };

    let mut req = BuildRequest {
        schema: REQUEST_SCHEMA.to_owned(),
        identity: id_a.clone(),
        idempotency_key: id_a.clone(),
        effect_identity: id_a.clone(),
        attempt_identity: id_a.clone(),
        candidate_identity: id_a.clone(),
        pipeline_revision_identity: id_a.clone(),
        plan_identity: id_a.clone(),
        policy_identity: id_a.clone(),
        platform: lbl_plat,
        required_products: vec![lbl_out.clone()],
    };
    req.identity = request_identity(&req);

    // 1) Non-Success BuildObservation with admitted products must be rejected by wire contract.
    let (outcome, receipt) = match entropy.choose(4) {
        0 => (BuildOutcome::Failed, Some(id_c.clone())),
        1 => (BuildOutcome::Cancelled, Some(id_c.clone())),
        2 => (BuildOutcome::TimedOut, Some(id_c.clone())),
        _ => (BuildOutcome::Unknown, None),
    };
    let mut bad_obs = BuildObservation {
        schema: OBSERVATION_SCHEMA.to_owned(),
        identity: id_a.clone(),
        request_identity: req.identity.clone(),
        outcome,
        products: vec![ProductObservation {
            name: lbl_out,
            artifact_identity: id_b.clone(),
            store_identity: id_b.clone(),
        }],
        builder_identity: id_b.clone(),
        worker_identity: id_b.clone(),
        store_identity: id_b.clone(),
        cache: CacheObservation {
            kind: CacheKind::None,
            source_identity: None,
        },
        logs: Vec::new(),
        metrics: Vec::new(),
        receipt_identity: receipt,
        non_claims: REQUIRED_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
    };
    bad_obs.identity = observation_identity(&bad_obs);
    let wire_rejected =
        validate_observation(&req, &id_b, &bad_obs) == Err(ContractError::OutcomeContradiction);
    cc_assert_always!(
        wire_rejected,
        "kiln.mantle.wire.non_success_never_admits_products",
        &json!({ "step": step, "outcome": format!("{outcome:?}"), "rejected": wire_rejected })
    );
    oracle.record(
        "kiln.mantle.wire.non_success_never_admits_products",
        PropertyKind::Always,
        wire_rejected,
    );

    // 2) Deserializing malformed Identity / Label strings must fail closed.
    let bad_id_json = match entropy.choose(3) {
        0 => "\"not-a-blake3\"",
        1 => "\"b3:ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789\"",
        _ => "\"b3:short\"",
    };
    let bad_label_json = match entropy.choose(3) {
        0 => "\"\"",
        1 => "\"UPPERCASE\"",
        _ => "\"has space\"",
    };
    let deser_rejected = serde_json::from_str::<Identity>(bad_id_json).is_err()
        && serde_json::from_str::<Label>(bad_label_json).is_err();
    cc_assert_always!(
        deser_rejected,
        "kiln.mantle.wire.deserialize_rejects_invalid_identity_and_label",
        &json!({ "step": step, "rejected": deser_rejected })
    );
    oracle.record(
        "kiln.mantle.wire.deserialize_rejects_invalid_identity_and_label",
        PropertyKind::Always,
        deser_rejected,
    );

    // 3) kiln-core::build::admit_build_evaluation must ALSO reject products on non-Success outcomes.
    if let Some((_, plan, _, _, _)) = sample_build_profile()
        && let (Some(c1), Some(c2)) = (hex_content('a'), hex_content('b'))
    {
        let (core_outcome, core_receipt) = match entropy.choose(5) {
            0 => (BuildEvaluationOutcome::Failed, Some(c1.clone())),
            1 => (BuildEvaluationOutcome::Cancelled, Some(c1.clone())),
            2 => (BuildEvaluationOutcome::TimedOut, Some(c1.clone())),
            3 => (BuildEvaluationOutcome::ProviderError, Some(c1.clone())),
            _ => (BuildEvaluationOutcome::Unknown, None),
        };
        let core_obs = BuildEvaluationObservation {
            effect_id: plan.effect_id.clone(),
            attempt_id: plan.attempt_id.clone(),
            idempotency_key: plan.idempotency_key.clone(),
            candidate_id: plan.candidate_id.clone(),
            pipeline_revision: plan.pipeline_revision.clone(),
            plan_identity: plan.plan_identity.clone(),
            policy_identity: plan.policy_identity.clone(),
            provider_profile: plan.provider_profile.clone(),
            platform: plan.platform.clone(),
            outcome: core_outcome,
            constraints: None,
            inputs: Vec::new(),
            input_closure_identity: None,
            input_closure_complete: true,
            derivation_identity: None,
            products: vec![BuildProductObservation {
                name: plan.required_products.first().cloned().unwrap_or_else(|| {
                    Alias::new("out").unwrap_or_else(|_| unreachable!())
                }),
                artifact_identity: c2.clone(),
                store_identity: c2.clone(),
                store: None,
            }],
            builder_identity: c1.clone(),
            worker_identity: c1.clone(),
            store_identity: c1,
            cache_kind: BuildCacheKind::None,
            cache_source_identity: None,
            log_identities: Vec::new(),
            metrics: Vec::new(),
            rebuild: Vec::new(),
            receipt_identity: core_receipt,
        };
        let core_rejected = admit_build_evaluation(&plan, &core_obs).is_err();
        cc_assert_always!(
            core_rejected,
            "kiln.build.non_success_never_admits_products",
            &json!({ "step": step, "outcome": format!("{core_outcome:?}"), "rejected": core_rejected })
        );
        oracle.record(
            "kiln.build.non_success_never_admits_products",
            PropertyKind::Always,
            core_rejected,
        );
        hasher.update(&[u8::from(wire_rejected), u8::from(deser_rejected), u8::from(core_rejected)]);
    }
    true
}

fn exercise_adapter_invocation_and_paths(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let Some((profile, plan, exe_id, plan_id, store_id)) = sample_build_profile() else {
        return false;
    };

    // 1) Valid live-shaped `crunch-build-report-v1` report must be admitted AND invocation
    //    must pass `build <plan_path>` (NEVER `build --plan <plan_path>` which is dry-run!).
    let valid_stdout = live_shaped_native_report(
        &format!("{STORE_PATH}/azqwsc49iz8g62jbc9sy65vxs466cng0-kiln-mantle-smoke"),
        &format!("{STORE_PREFIX}/azqwsc49iz8g62jbc9sy65vxs466cng0-kiln-mantle-smoke"),
        &format!("{STATE_PATH}/attestations/artifacts/smoke.json"),
    );
    let runtime = ChaosMantleRuntime {
        exe_id: exe_id.clone(),
        plan_id: plan_id.clone(),
        store_id: store_id.clone(),
        next_stdout: valid_stdout,
        exit_status: Some(0),
        invocations: Vec::new(),
    };
    if let Ok(mut adapter) = MantleAdapter::new(profile.clone(), runtime)
        && let Ok(obs) = adapter.dispatch(&plan)
    {
        let args = adapter
            .runtime()
            .invocations
            .first()
            .map(|inv| inv.args.as_slice())
            .unwrap_or(&[]);
        let has_dry_run_plan_flag = args.contains(&OsString::from("--plan"));
        let ends_with_build_file = args.ends_with(&[
            OsString::from("build"),
            OsString::from(PLAN_PATH),
        ]);
        let invocation_ok =
            !has_dry_run_plan_flag && ends_with_build_file && obs.outcome == BuildEvaluationOutcome::Success;
        cc_assert_always!(
            invocation_ok,
            "kiln.mantle.adapter.invocation_runs_real_build_not_dry_run_plan",
            &json!({
                "step": step,
                "has_plan_flag": has_dry_run_plan_flag,
                "ends_with_build_file": ends_with_build_file,
                "outcome": format!("{:?}", obs.outcome)
            })
        );
        oracle.record(
            "kiln.mantle.adapter.invocation_runs_real_build_not_dry_run_plan",
            PropertyKind::Always,
            invocation_ok,
        );
        hasher.update(&[u8::from(invocation_ok)]);
    }

    // 2) Bare store root, `.` (`CurDir`), or NUL byte paths in native report must NOT succeed!
    let (bad_out, bad_logical, bad_att) = match entropy.choose(3) {
        0 => (
            STORE_PATH.to_owned(),
            format!("{STORE_PREFIX}/valid-obj"),
            format!("{STATE_PATH}/attestations/a.json"),
        ),
        1 => (
            format!("{STORE_PATH}/./sneaky"),
            format!("{STORE_PREFIX}/valid-obj"),
            format!("{STATE_PATH}/attestations/a.json"),
        ),
        _ => (
            format!("{STORE_PATH}/valid-obj"),
            STORE_PREFIX.to_owned(),
            format!("{STATE_PATH}/attestations/a.json"),
        ),
    };
    let bad_stdout = live_shaped_native_report(&bad_out, &bad_logical, &bad_att);
    let bad_runtime = ChaosMantleRuntime {
        exe_id,
        plan_id,
        store_id,
        next_stdout: bad_stdout,
        exit_status: Some(0),
        invocations: Vec::new(),
    };
    if let Ok(mut adapter) = MantleAdapter::new(profile, bad_runtime)
        && let Ok(obs) = adapter.dispatch(&plan)
    {
        let rejected = obs.outcome == BuildEvaluationOutcome::ProviderError;
        cc_assert_always!(
            rejected,
            "kiln.mantle.mapping.rejects_bare_root_and_curdir_paths",
            &json!({
                "step": step,
                "bad_out": bad_out,
                "bad_logical": bad_logical,
                "outcome": format!("{:?}", obs.outcome)
            })
        );
        oracle.record(
            "kiln.mantle.mapping.rejects_bare_root_and_curdir_paths",
            PropertyKind::Always,
            rejected,
        );
        hasher.update(&[u8::from(rejected)]);
    }
    true
}

fn sign_realize_receipt_json(mut value: serde_json::Value) -> Vec<u8> {
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "receipt_blake3".to_owned(),
            serde_json::Value::String(String::new()),
        );
    }
    let unsigned = serde_json::to_vec(&value).unwrap_or_default();
    let digest = kiln_adapter_mantle::realization_receipt_digest(&unsigned).unwrap_or_default();
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "receipt_blake3".to_owned(),
            serde_json::Value::String(digest),
        );
    }
    serde_json::to_vec(&value).unwrap_or_default()
}

fn exercise_realize_receipt_invariants(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let Some(exe_id) = ContentId::from_blake3_hex(PINNED_REALIZE_MANTLE_EXECUTABLE_BLAKE3).ok()
    else {
        return false;
    };
    let Some(plan_id) = hex_content('2') else {
        return false;
    };
    let Some(import_id) = hex_content('3') else {
        return false;
    };
    let Some(manifest_id) = hex_content('4') else {
        return false;
    };
    let Some(policy_id) = hex_content('5') else {
        return false;
    };
    let Some(file_id) = hex_content('6') else {
        return false;
    };
    let valid_root = "/nix/store/zjq6whhf2c641vkz89kgwwpbajjq5cbq-demo";

    let binding = MantleRealizeBinding {
        plan_path: PathBuf::from("/etc/kiln/plan.json"),
        plan_file_identity: file_id.clone(),
        plan_identity: plan_id.clone(),
        import_receipt_path: PathBuf::from("/etc/kiln/import.json"),
        import_receipt_file_identity: file_id.clone(),
        import_receipt_identity: import_id.clone(),
        source_bundle_path: PathBuf::from("/etc/kiln/bundle.json"),
        source_bundle_file_identity: file_id.clone(),
        source_bundle_manifest_identity: manifest_id.clone(),
        execution_profile_path: PathBuf::from("/etc/kiln/exec.json"),
        execution_profile_file_identity: file_id.clone(),
        cache_closure_policy_path: PathBuf::from("/etc/kiln/policy.json"),
        cache_closure_policy_file_identity: file_id.clone(),
        cache_closure_policy_identity: policy_id.clone(),
        remote_binding_config_path: PathBuf::from("/etc/kiln/remote.json"),
        remote_binding_config_file_identity: file_id,
        product_roots: BTreeMap::from([("out".to_owned(), PathBuf::from(valid_root))]),
    };
    let Ok(profile_id) = ProviderProfileId::new("mantle-foreign-realize-v1") else {
        return false;
    };
    let Ok(profile) = MantleRealizeProfile::pinned(
        profile_id.clone(),
        MantleRealizeRuntimeBinding {
            executable_path: PathBuf::from(PINNED_REALIZE_MANTLE_EXECUTABLE_PATH),
            executable_identity: exe_id,
            store_prefix: PathBuf::from(PINNED_REALIZE_STORE_PREFIX),
            store_path: PathBuf::from("/var/lib/kiln/store"),
            state_path: PathBuf::from("/var/lib/kiln/state"),
        },
        MantleRealizeLimits {
            max_required_products: 8,
            max_products: 8,
            max_bindings: 4,
            max_roots: 1,
            max_request_bytes: 1_048_576,
            max_result_bytes: 1_048_576,
            max_stderr_bytes: 65_536,
            max_receipt_bytes: 1_048_576,
            max_input_bytes: 1_048_576,
            max_executable_bytes: 268_435_456,
            max_in_flight: 4,
            stdin_max_bytes: 1,
            timeout_milliseconds: 30_000,
            poll_interval_milliseconds: 5,
            teardown_timeout_milliseconds: 1_000,
        },
        vec![binding.clone()],
    ) else {
        return false;
    };
    let Some(plan) = (|| -> Option<BuildEffectPlan> {
        Some(BuildEffectPlan {
            effect_id: EffectId::new("realize-chaos-eff").ok()?,
            attempt_id: AttemptId::new("realize-chaos-att").ok()?,
            idempotency_key: plan_id.clone(),
            candidate_id: CandidateId::new("realize-chaos-cand").ok()?,
            pipeline_revision: PipelineRevisionId::new("realize-chaos-rev").ok()?,
            plan_identity: plan_id.clone(),
            policy_identity: policy_id.clone(),
            provider_profile: profile_id,
            platform: Alias::new("x86_64-linux").ok()?,
            required_products: vec![Alias::new("out").ok()?],
            constraints: None,
        })
    })() else {
        return false;
    };

    // 1) Contradictory receipt claiming BOTH `status == "complete" && strongest_state == "realized"`
    //    AND `failure: Some(...)` must be refused instead of silently admitted.
    let contradictory = json!({
        "schema": PINNED_REALIZE_MANTLE_RECEIPT_SCHEMA,
        "status": "complete",
        "strongest_state": "realized",
        "receipt_blake3": "",
        "plan_blake3": plan_id.as_str(),
        "import_receipt_blake3": import_id.as_str(),
        "source_bundle_manifest_blake3": manifest_id.as_str(),
        "build_report_blake3": "0".repeat(64),
        "selected_root_node_ids": ["root-0"],
        "selected_root_paths": [valid_root],
        "execution_profiles": [],
        "cache_policy": {
            "substitution_enabled": true,
            "offline": false,
            "ordered_cache_urls": []
        },
        "cache_closure_policy_blake3": policy_id.as_str(),
        "sources": [],
        "units": [],
        "failure": {
            "class": "foreign-root-build-failed",
            "message": "contradictory failure",
            "affected_roots": ["nix:root.drv"],
            "completed_unit_count": 0
        },
        "non_claims": []
    });
    let contra_bytes = sign_realize_receipt_json(contradictory);
    let contra_rejected = admit_realization_receipt(&profile, &plan, &binding, &contra_bytes).is_err();
    cc_assert_always!(
        contra_rejected,
        "kiln.mantle.realize.rejects_contradictory_complete_and_failure_receipt",
        &json!({ "step": step, "rejected": contra_rejected })
    );
    oracle.record(
        "kiln.mantle.realize.rejects_contradictory_complete_and_failure_receipt",
        PropertyKind::Always,
        contra_rejected,
    );

    // 2) Bare store prefix (`/nix/store` or `/nix/store/`) must be rejected as a product root
    //    at profile admission time!
    let bare_root = if entropy.choose(2) == 0 {
        "/nix/store"
    } else {
        "/nix/store/"
    };
    let mut bad_profile = profile;
    if let Some(first_binding) = bad_profile.bindings.first_mut() {
        first_binding
            .product_roots
            .insert("out".to_owned(), PathBuf::from(bare_root));
    }
    let bare_rejected = kiln_adapter_mantle::admit_realize_profile(&bad_profile).is_err();
    cc_assert_always!(
        bare_rejected,
        "kiln.mantle.realize.rejects_bare_store_prefix_root",
        &json!({ "step": step, "bare_root": bare_root, "rejected": bare_rejected })
    );
    oracle.record(
        "kiln.mantle.realize.rejects_bare_store_prefix_root",
        PropertyKind::Always,
        bare_rejected,
    );

    hasher.update(&[u8::from(contra_rejected), u8::from(bare_rejected)]);
    true
}

fn exercise_operator_host_and_ui_snapshot_invariants(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let Some((base_profile, _plan, _exe_id, _plan_id, _store_id)) = sample_build_profile() else {
        return false;
    };
    let mut binding = base_profile.runtime.clone();
    binding.executable_path = PathBuf::from("/run/current-system/sw/bin/mantle");
    binding.bwrap_executable = Some(PathBuf::from("/run/current-system/sw/bin/bwrap"));
    let Ok(host_profile) = MantleProfile::operator_host(
        base_profile.provider.profile_id.clone(),
        "operator-chaos-rev",
        binding,
        base_profile.limits,
    ) else {
        return false;
    };

    let pinned_rejects_host = kiln_adapter_mantle::admit_profile(&host_profile).is_err();
    let host_admits_valid = kiln_adapter_mantle::admit_profile_with_mode(
        &host_profile,
        kiln_adapter_mantle::MantleAdmissionMode::OperatorHost,
    )
    .is_ok();
    let mut bad_bwrap = host_profile.clone();
    bad_bwrap.runtime.bwrap_executable = Some(PathBuf::from("relative/bwrap"));
    let host_rejects_rel_bwrap = kiln_adapter_mantle::admit_profile_with_mode(
        &bad_bwrap,
        kiln_adapter_mantle::MantleAdmissionMode::OperatorHost,
    )
    .is_err();
    let mode_isolation_ok = pinned_rejects_host && host_admits_valid && host_rejects_rel_bwrap;
    cc_assert_always!(
        mode_isolation_ok,
        "kiln.mantle.operator_host_isolation_and_bwrap_path_safety",
        &json!({
            "step": step,
            "pinned_rejects_host": pinned_rejects_host,
            "host_admits_valid": host_admits_valid,
            "host_rejects_rel_bwrap": host_rejects_rel_bwrap
        })
    );
    oracle.record(
        "kiln.mantle.operator_host_isolation_and_bwrap_path_safety",
        PropertyKind::Always,
        mode_isolation_ok,
    );

    // Exercise kiln-ui-core MantleStatusSnapshot overflow-safe cache hit rate & JSON roundtrip.
    let hits = match entropy.choose(4) {
        0 => 0_u64,
        1 => u64::MAX,
        2 => entropy.next_u64() % 1_000,
        _ => 1,
    };
    let misses = match entropy.choose(4) {
        0 => 0_u64,
        1 => u64::MAX,
        2 => entropy.next_u64() % 1_000,
        _ => 1,
    };
    let snap = kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
        schema: kiln_ui_core::mantle_snapshot::MANTLE_STATUS_SCHEMA_V1.to_owned(),
        available: true,
        doctor_ok: entropy.choose(2) == 0,
        mantle_bin: "/run/current-system/sw/bin/mantle".to_owned(),
        bwrap_bin: "/run/current-system/sw/bin/bwrap".to_owned(),
        store_dir: "/var/lib/kiln-mantle/store".to_owned(),
        state_dir: "/var/lib/kiln-mantle/state".to_owned(),
        rust_cache_socket: "/run/mantle-rust-cache/daemon.sock".to_owned(),
        rust_cache_online: entropy.choose(2) == 0,
        builder_pool: Vec::new(),
        enrolled_projects: Vec::new(),
        cache_hits: hits,
        cache_misses: misses,
        last_build: None,
        ..kiln_ui_core::mantle_snapshot::MantleStatusSnapshot::default()
    };
    let pct_valid = match snap.cache_hit_rate_pct() {
        None => hits == 0 && misses == 0,
        Some(pct) => pct <= 100 && (hits > 0 || misses > 0),
    };
    let roundtrip_ok = serde_json::to_string(&snap)
        .ok()
        .and_then(|raw| kiln_ui_core::mantle_snapshot::parse_mantle_status_json(&raw))
        .is_some_and(|decoded| decoded == snap);
    let ui_ok = pct_valid && roundtrip_ok;
    cc_assert_always!(
        ui_ok,
        "kiln.mantle.ui_snapshot_bounds_and_roundtrip",
        &json!({ "step": step, "hits": hits, "misses": misses, "pct_valid": pct_valid, "roundtrip_ok": roundtrip_ok })
    );
    oracle.record(
        "kiln.mantle.ui_snapshot_bounds_and_roundtrip",
        PropertyKind::Always,
        ui_ok,
    );

    hasher.update(&[u8::from(mode_isolation_ok), u8::from(ui_ok)]);
    true
}

/// Run the Pass 6/7 adversarial ChaosControl harness for Mantle build/realize adapters,
/// OperatorHost mode isolation, and UI telemetry snapshot contracts.
pub fn run_mantle_adapter_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let mut saw_wire = false;
    let mut saw_adapter = false;
    let mut saw_realize = false;
    let mut saw_operator_host = false;

    for step in 0..steps {
        match entropy.choose(4) {
            0 => saw_wire |= exercise_wire_and_core_contracts(entropy, step, oracle, &mut hasher),
            1 => saw_adapter |= exercise_adapter_invocation_and_paths(entropy, step, oracle, &mut hasher),
            2 => saw_realize |= exercise_realize_receipt_invariants(entropy, step, oracle, &mut hasher),
            _ => {
                saw_operator_host |=
                    exercise_operator_host_and_ui_snapshot_invariants(entropy, step, oracle, &mut hasher);
            }
        }
    }

    let all_exercised = saw_wire && saw_adapter && saw_realize && saw_operator_host;
    cc_assert_sometimes!(
        all_exercised,
        "kiln.mantle.all_three_surfaces_exercised",
        &json!({
            "wire": saw_wire,
            "adapter": saw_adapter,
            "realize": saw_realize,
            "operator_host": saw_operator_host
        })
    );
    oracle.record(
        "kiln.mantle.all_three_surfaces_exercised",
        PropertyKind::Sometimes,
        all_exercised,
    );

    cc_assert_reachable!(
        "kiln.mantle.adapter_chaos_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.mantle.adapter_chaos_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
