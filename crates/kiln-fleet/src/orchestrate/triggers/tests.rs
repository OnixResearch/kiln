//! Unit and integration tests for the CI trigger shell
//! (`r[kiln.ci.sched.taxonomy]`): persistent cursors, webhook convergence,
//! `Force` validation and `Dependent` parent-result triggers, plus negatives.

use std::sync::Arc;

use kiln_ci_core::ci_scheduler::{
    DeliveryOrigin, ForceParamValue, SchedulerDefinition, SchedulerId,
};
use kiln_ci_core::monorepo::{ChangedFallback, ChangedFiles};
use kiln_ci_core::types::{CandidateId, EvaluationId, ExternalRef};

use super::{
    BlockReason, ForceRequest, ParentOutcome, ParentStatus, PollTarget, RefChange, RefObserver,
    StartDecision, StateFile, TriggerCoordinator, TriggerError, TriggerRuntimeConfig, spawn_actor,
};
use crate::orchestrate::plane::ControlPlaneStatus;

const REV_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REV_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const REV_C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const HOUR: u64 = 3_600;

/// Label, submitted parameters and the diagnostic code the core must raise.
type ForceCase<'a> = (&'a str, Vec<(&'a str, ForceParamValue)>, &'a str);

fn dbg<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

use crate::base::test_json_at as at;

fn definition(value: serde_json::Value) -> Result<SchedulerDefinition, String> {
    serde_json::from_value(value).map_err(dbg)
}

fn utc() -> serde_json::Value {
    serde_json::json!({ "iana_label": "UTC", "utc_offset_minutes": 0 })
}

fn main_ci() -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "main-ci",
        "rule": { "kind": "single_branch", "branch": "main" },
    }))
}

fn any_branch_docs_only() -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "docs-ci",
        "rule": { "kind": "any_branch", "filter": { "paths": ["docs/**"] } },
    }))
}

fn force_deploy() -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "force-deploy",
        "rule": { "kind": "force", "schema": { "params": [
            { "name": "target", "param_type": { "type": "choice", "allowed": ["x86", "arm"] },
              "required": true },
            { "name": "jobs", "param_type": { "type": "int", "min": 1, "max": 64 },
              "required": false, "default": { "type": "int", "value": 4 } },
        ] } },
    }))
}

fn dependent(require_green: bool) -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "post-build",
        "rule": { "kind": "dependent", "upstream_scheduler": "main-ci", "require_green": require_green },
    }))
}

fn periodic(policy: &str) -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "hourly",
        "rule": { "kind": "periodic", "schedule": {
            "interval_seconds": HOUR, "timezone": utc(), "missed_tick_policy": policy,
        } },
    }))
}

fn nightly(offset_minutes: i16) -> Result<SchedulerDefinition, String> {
    definition(serde_json::json!({
        "id": "nightly",
        "rule": { "kind": "nightly", "schedule": {
            "hour": 2, "minute": 0, "day_of_week_mask": 127,
            "timezone": { "iana_label": "Fixed", "utc_offset_minutes": offset_minutes },
            "missed_tick_policy": "skip",
        } },
    }))
}

fn repository() -> Result<ExternalRef, String> {
    ExternalRef::new("git", "repository", "OnixResearch/kiln").map_err(dbg)
}

fn change_on(ref_name: &str, revision: &str) -> Result<RefChange, String> {
    RefChange::new(
        repository()?,
        ref_name,
        revision,
        "alice",
        ChangedFiles::Fallback(ChangedFallback::NoBase),
    )
    .map_err(dbg)
}

fn change(revision: &str) -> Result<RefChange, String> {
    change_on("refs/heads/main", revision)
}

fn code(error: &TriggerError) -> String {
    match error {
        TriggerError::Rejected(diagnostic) => diagnostic.code.clone(),
        other => other.to_string(),
    }
}

fn open_coordinator(
    definitions: Vec<SchedulerDefinition>,
    path: &std::path::Path,
    capacity: Option<usize>,
) -> Result<TriggerCoordinator, String> {
    let state = Some(StateFile::new(path.to_path_buf()));
    match capacity {
        Some(cap) => TriggerCoordinator::open_with_capacity(definitions, state, cap),
        None => TriggerCoordinator::open(definitions, state),
    }
    .map_err(dbg)
}

fn open_with(
    definitions: Vec<SchedulerDefinition>,
    path: &std::path::Path,
) -> Result<TriggerCoordinator, String> {
    open_coordinator(definitions, path, None)
}

fn decision_for<'a>(
    decisions: &'a [(String, StartDecision)],
    scheduler: &str,
) -> Result<&'a StartDecision, String> {
    decisions
        .iter()
        .find(|(id, _)| id == scheduler)
        .map(|(_, decision)| decision)
        .ok_or_else(|| format!("no decision for {scheduler}"))
}

fn force(nonce: &str, params: &[(&str, ForceParamValue)]) -> Result<ForceRequest, String> {
    Ok(ForceRequest {
        actor: "operator".to_owned(),
        candidate_id: CandidateId::new("cand-force").map_err(dbg)?,
        request_nonce: nonce.to_owned(),
        params: params
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()))
            .collect(),
    })
}

fn parent(status: ParentStatus, evaluation: &str) -> Result<ParentOutcome, String> {
    Ok(ParentOutcome {
        upstream_scheduler: SchedulerId::new("main-ci").map_err(dbg)?,
        evaluation_id: EvaluationId::new(evaluation).map_err(dbg)?,
        candidate_id: CandidateId::new(format!("git:{REV_A}")).map_err(dbg)?,
        status,
    })
}

// ---- (a) persistent-cursor change pollers ---------------------------------

#[test]
fn poller_cursor_survives_restart_and_never_restarts_a_seen_revision() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let repo = repository()?;
    {
        let mut coordinator = open_with(vec![main_ci()?], &path)?;
        let decisions = coordinator.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
        assert!(matches!(
            decision_for(&decisions, "main-ci")?,
            StartDecision::Admitted(_)
        ));
        let cursor = coordinator
            .poller_cursor(&repo, "refs/heads/main")
            .ok_or("cursor missing after first poll")?;
        assert_eq!(
            (cursor.sequence, cursor.last_seen_revision.as_str()),
            (1, REV_A)
        );
    }

    let mut restarted = open_with(vec![main_ci()?], &path)?;
    let cursor = restarted
        .poller_cursor(&repo, "refs/heads/main")
        .ok_or("cursor lost across restart")?;
    assert_eq!(
        (cursor.sequence, cursor.last_seen_revision.as_str()),
        (1, REV_A)
    );
    assert_eq!(restarted.logical_start_count(), 1);

    let again = restarted.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
    assert_eq!(decision_for(&again, "main-ci")?, &StartDecision::NoChange);
    assert_eq!(restarted.logical_start_count(), 1);

    let next = restarted.poll_ref(&change(REV_B)?, &[]).map_err(dbg)?;
    assert!(matches!(
        decision_for(&next, "main-ci")?,
        StartDecision::Admitted(_)
    ));
    let cursor = restarted
        .poller_cursor(&repo, "refs/heads/main")
        .ok_or("cursor missing after second poll")?;
    assert_eq!(
        (cursor.sequence, cursor.last_seen_revision.as_str()),
        (2, REV_B)
    );
    Ok(())
}

#[test]
fn filtered_poll_still_advances_the_persisted_cursor() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let repo = repository()?;
    let mut coordinator = open_with(vec![main_ci()?], &path)?;
    let decisions = coordinator
        .poll_ref(&change_on("refs/heads/dev", REV_A)?, &[])
        .map_err(dbg)?;
    assert!(matches!(
        decision_for(&decisions, "main-ci")?,
        StartDecision::Filtered(_)
    ));
    assert_eq!(coordinator.logical_start_count(), 0);
    drop(coordinator);

    let restarted = open_with(vec![main_ci()?], &path)?;
    let cursor = restarted
        .poller_cursor(&repo, "refs/heads/dev")
        .ok_or("filtered observation did not persist its cursor")?;
    assert_eq!(cursor.last_seen_revision, REV_A);
    Ok(())
}

#[test]
fn shared_cursor_fans_out_to_every_ref_scheduler_once() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![main_ci()?, any_branch_docs_only()?], None).map_err(dbg)?;
    let mut change = change(REV_A)?;
    change.changed = ChangedFiles::Exact(["docs/a.md".to_owned()].into_iter().collect());
    let decisions = coordinator.poll_ref(&change, &[]).map_err(dbg)?;
    assert!(matches!(
        decision_for(&decisions, "main-ci")?,
        StartDecision::Admitted(_)
    ));
    assert!(matches!(
        decision_for(&decisions, "docs-ci")?,
        StartDecision::Admitted(_)
    ));
    // A second poll of the same revision starts nothing for either scheduler.
    let again = coordinator.poll_ref(&change, &[]).map_err(dbg)?;
    assert!(
        again
            .iter()
            .all(|(_, decision)| *decision == StartDecision::NoChange)
    );
    assert_eq!(coordinator.logical_start_count(), 2);
    Ok(())
}

#[test]
fn change_filter_excludes_non_matching_paths() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![any_branch_docs_only()?], None).map_err(dbg)?;
    let mut source = change(REV_A)?;
    source.changed = ChangedFiles::Exact(["src/main.rs".to_owned()].into_iter().collect());
    let decisions = coordinator.poll_ref(&source, &[]).map_err(dbg)?;
    assert!(matches!(
        decision_for(&decisions, "docs-ci")?,
        StartDecision::Filtered(_)
    ));
    assert_eq!(coordinator.logical_start_count(), 0);
    Ok(())
}

#[test]
fn poll_targeting_a_non_ref_scheduler_is_rejected() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![main_ci()?, force_deploy()?], None).map_err(dbg)?;
    let error = coordinator
        .poll_ref(&change(REV_A)?, &["force-deploy".to_owned()])
        .err()
        .ok_or("force scheduler accepted a poller observation")?;
    assert_eq!(code(&error), "scheduler_kind_mismatch");
    let unknown = coordinator
        .poll_ref(&change(REV_A)?, &["nope".to_owned()])
        .err()
        .ok_or("unknown scheduler accepted")?;
    assert_eq!(unknown, TriggerError::UnknownScheduler("nope".to_owned()));
    assert_eq!(coordinator.logical_start_count(), 0);
    Ok(())
}

#[test]
fn unwritable_state_acknowledges_nothing_and_rolls_back() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("missing-directory").join("state.json");
    let repo = repository()?;
    let mut coordinator = open_with(vec![main_ci()?], &path)?;
    let error = coordinator
        .poll_ref(&change(REV_A)?, &[])
        .err()
        .ok_or("poll was acknowledged although persistence failed")?;
    assert!(matches!(error, TriggerError::Persist(_)), "{error}");
    assert_eq!(coordinator.logical_start_count(), 0);
    assert!(
        coordinator
            .poller_cursor(&repo, "refs/heads/main")
            .is_none()
    );
    Ok(())
}

// ---- (b) webhook convergence ----------------------------------------------

#[test]
fn repeated_webhook_deliveries_and_poller_converge_on_one_start() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_with(vec![main_ci()?], &path)?;

    let first = coordinator
        .deliver_webhook("delivery-1", &change(REV_A)?)
        .map_err(dbg)?;
    let StartDecision::Admitted(start) = decision_for(&first, "main-ci")? else {
        return Err("first webhook was not admitted".to_owned());
    };
    assert_eq!(
        start.origins,
        vec![DeliveryOrigin::Webhook {
            delivery_id: "delivery-1".to_owned()
        }]
    );

    // Exact redelivery: converges and records nothing new.
    let journal_len = StateFile::new(path.clone()).load()?.journal.len();
    let redelivery = coordinator
        .deliver_webhook("delivery-1", &change(REV_A)?)
        .map_err(dbg)?;
    assert_eq!(
        decision_for(&redelivery, "main-ci")?,
        &StartDecision::Deduplicated {
            logical_start_id: start.logical_start_id.clone(),
            observed_origins: 1,
        }
    );
    assert_eq!(
        StateFile::new(path.clone()).load()?.journal.len(),
        journal_len
    );

    // A different delivery id and the poller observing the same revision add origins only.
    let second = coordinator
        .deliver_webhook("delivery-2", &change(REV_A)?)
        .map_err(dbg)?;
    assert!(matches!(
        decision_for(&second, "main-ci")?,
        StartDecision::Deduplicated {
            observed_origins: 2,
            ..
        }
    ));
    let polled = coordinator.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
    assert!(matches!(
        decision_for(&polled, "main-ci")?,
        StartDecision::Deduplicated {
            observed_origins: 3,
            ..
        }
    ));
    assert_eq!(coordinator.logical_start_count(), 1);
    drop(coordinator);

    // Dedup history survives a restart: redelivery is still not a new start.
    let mut restarted = open_with(vec![main_ci()?], &path)?;
    assert_eq!(restarted.logical_start_count(), 1);
    let after_restart = restarted
        .deliver_webhook("delivery-1", &change(REV_A)?)
        .map_err(dbg)?;
    assert!(matches!(
        decision_for(&after_restart, "main-ci")?,
        StartDecision::Deduplicated {
            observed_origins: 3,
            ..
        }
    ));
    let recorded = restarted
        .logical_start(&start.logical_start_id)
        .ok_or("start missing after restart")?;
    assert_eq!(recorded.origins.len(), 3);
    Ok(())
}

#[test]
fn poller_first_then_webhook_converges_too() -> Result<(), String> {
    let mut coordinator = TriggerCoordinator::open(vec![main_ci()?], None).map_err(dbg)?;
    let polled = coordinator.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
    assert!(matches!(
        decision_for(&polled, "main-ci")?,
        StartDecision::Admitted(_)
    ));
    let hook = coordinator
        .deliver_webhook("d-1", &change(REV_A)?)
        .map_err(dbg)?;
    assert!(matches!(
        decision_for(&hook, "main-ci")?,
        StartDecision::Deduplicated {
            observed_origins: 2,
            ..
        }
    ));
    assert_eq!(coordinator.logical_start_count(), 1);
    Ok(())
}

#[test]
fn webhook_naming_a_conflicting_candidate_is_refused_without_state_change() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_with(vec![main_ci()?], &path)?;
    coordinator
        .deliver_webhook("d-1", &change(REV_A)?)
        .map_err(dbg)?;
    let before = StateFile::new(path.clone()).load()?;
    let forged = change(REV_A)?.with_candidate(CandidateId::new("other-candidate").map_err(dbg)?);
    let error = coordinator
        .deliver_webhook("d-2", &forged)
        .err()
        .ok_or("conflicting candidate was accepted")?;
    assert_eq!(code(&error), "dedup_candidate_conflict");
    assert_eq!(StateFile::new(path).load()?, before);
    Ok(())
}

#[test]
fn webhook_rejects_invalid_delivery_ids_and_changes() -> Result<(), String> {
    let mut coordinator = TriggerCoordinator::open(vec![main_ci()?], None).map_err(dbg)?;
    let oversized = "x".repeat(129);
    for bad in ["", "line\nbreak", oversized.as_str()] {
        let error = coordinator
            .deliver_webhook(bad, &change(REV_A)?)
            .err()
            .ok_or("invalid delivery id accepted")?;
        assert_eq!(code(&error), "invalid_trigger_text");
    }
    assert!(
        RefChange::new(
            repository()?,
            "refs/heads/main",
            "",
            "alice",
            ChangedFiles::Fallback(ChangedFallback::NoBase),
        )
        .is_err()
    );
    assert_eq!(coordinator.logical_start_count(), 0);
    Ok(())
}

// ---- (c) Force parameter validation ---------------------------------------

#[test]
fn force_applies_defaults_and_converges_on_repeated_nonce() -> Result<(), String> {
    let mut coordinator = TriggerCoordinator::open(vec![force_deploy()?], None).map_err(dbg)?;
    let request = force(
        "n-1",
        &[("target", ForceParamValue::Choice("x86".to_owned()))],
    )?;
    let admitted = coordinator
        .submit_force("force-deploy", &request)
        .map_err(dbg)?;
    assert!(matches!(admitted.decision, StartDecision::Admitted(_)));
    assert_eq!(admitted.params.get("jobs"), Some(&ForceParamValue::Int(4)));
    assert_eq!(
        admitted.params.get("target"),
        Some(&ForceParamValue::Choice("x86".to_owned()))
    );
    let repeat = coordinator
        .submit_force("force-deploy", &request)
        .map_err(dbg)?;
    assert!(matches!(
        repeat.decision,
        StartDecision::Deduplicated { .. }
    ));
    assert_eq!(coordinator.logical_start_count(), 1);
    Ok(())
}

#[test]
fn force_fails_closed_on_every_invalid_parameter_shape() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_with(vec![force_deploy()?], &path)?;
    let cases: Vec<ForceCase<'_>> = vec![
        ("missing required", vec![], "missing_required_force_param"),
        (
            "unknown param",
            vec![
                ("target", ForceParamValue::Choice("x86".to_owned())),
                ("rm_rf", ForceParamValue::Bool(true)),
            ],
            "unknown_force_param",
        ),
        (
            "above max",
            vec![
                ("target", ForceParamValue::Choice("x86".to_owned())),
                ("jobs", ForceParamValue::Int(65)),
            ],
            "force_param_above_max",
        ),
        (
            "below min",
            vec![
                ("target", ForceParamValue::Choice("x86".to_owned())),
                ("jobs", ForceParamValue::Int(0)),
            ],
            "force_param_below_min",
        ),
        (
            "bad choice",
            vec![("target", ForceParamValue::Choice("riscv".to_owned()))],
            "force_param_invalid_choice",
        ),
        (
            "type mismatch",
            vec![("target", ForceParamValue::Text("x86".to_owned()))],
            "force_param_type_mismatch",
        ),
    ];
    for (label, params, expected) in cases {
        let request = force(&format!("nonce-{label}"), &params)?;
        let error = coordinator
            .submit_force("force-deploy", &request)
            .err()
            .ok_or_else(|| format!("{label}: invalid force was admitted"))?;
        assert_eq!(code(&error), expected, "{label}");
    }
    assert_eq!(coordinator.logical_start_count(), 0);
    // Nothing invalid was ever persisted.
    assert_eq!(StateFile::new(path).load()?.journal.len(), 0);
    Ok(())
}

#[test]
fn force_rejects_bad_scheduler_actor_and_nonce() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![main_ci()?, force_deploy()?], None).map_err(dbg)?;
    let valid = force(
        "n-1",
        &[("target", ForceParamValue::Choice("arm".to_owned()))],
    )?;

    let wrong_kind = coordinator
        .submit_force("main-ci", &valid)
        .err()
        .ok_or("force accepted by a branch scheduler")?;
    assert_eq!(code(&wrong_kind), "scheduler_kind_mismatch");

    let unknown = coordinator
        .submit_force("missing", &valid)
        .err()
        .ok_or("force accepted by an unknown scheduler")?;
    assert_eq!(
        unknown,
        TriggerError::UnknownScheduler("missing".to_owned())
    );

    let mut no_actor = valid.clone();
    no_actor.actor = String::new();
    let error = coordinator
        .submit_force("force-deploy", &no_actor)
        .err()
        .ok_or("empty actor accepted")?;
    assert_eq!(code(&error), "invalid_trigger_text");

    let mut no_nonce = valid;
    no_nonce.request_nonce = String::new();
    let error = coordinator
        .submit_force("force-deploy", &no_nonce)
        .err()
        .ok_or("empty nonce accepted")?;
    assert_eq!(code(&error), "invalid_force_nonce");
    assert_eq!(coordinator.logical_start_count(), 0);
    Ok(())
}

#[test]
fn force_nonce_reuse_with_different_params_is_refused_even_after_restart() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let original = force(
        "n-1",
        &[("target", ForceParamValue::Choice("x86".to_owned()))],
    )?;
    {
        let mut coordinator = open_with(vec![force_deploy()?], &path)?;
        coordinator
            .submit_force("force-deploy", &original)
            .map_err(dbg)?;
    }
    let mut restarted = open_with(vec![force_deploy()?], &path)?;
    let tampered = force(
        "n-1",
        &[("target", ForceParamValue::Choice("arm".to_owned()))],
    )?;
    let error = restarted
        .submit_force("force-deploy", &tampered)
        .err()
        .ok_or("nonce reuse with different params was accepted")?;
    assert_eq!(code(&error), "force_params_conflict");
    let same = restarted
        .submit_force("force-deploy", &original)
        .map_err(dbg)?;
    assert!(matches!(same.decision, StartDecision::Deduplicated { .. }));
    assert_eq!(restarted.logical_start_count(), 1);
    Ok(())
}

// ---- (d) Dependent parent-result triggers ---------------------------------

#[test]
fn dependent_fires_only_for_a_successful_parent_and_is_idempotent() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![main_ci()?, dependent(true)?], None).map_err(dbg)?;
    let outcome = parent(ParentStatus::Succeeded, "eval-1")?;
    let StartDecision::Admitted(start) = coordinator
        .on_parent_result("post-build", &outcome)
        .map_err(dbg)?
    else {
        return Err("successful parent did not fire the dependent start".to_owned());
    };
    // Bound to the exact parent candidate and evaluation.
    assert_eq!(start.candidate_id, outcome.candidate_id);
    assert_eq!(
        start.origins,
        vec![DeliveryOrigin::DependentParent {
            evaluation_id: outcome.evaluation_id.clone()
        }]
    );
    let repeat = coordinator
        .on_parent_result("post-build", &outcome)
        .map_err(dbg)?;
    assert!(matches!(repeat, StartDecision::Deduplicated { .. }));
    assert_eq!(coordinator.logical_start_count(), 1);
    Ok(())
}

#[test]
fn dependent_is_blocked_by_failed_or_cancelled_parent_regardless_of_require_green()
-> Result<(), String> {
    for require_green in [true, false] {
        let mut coordinator =
            TriggerCoordinator::open(vec![main_ci()?, dependent(require_green)?], None)
                .map_err(dbg)?;
        let failed = coordinator
            .on_parent_result("post-build", &parent(ParentStatus::Failed, "eval-f")?)
            .map_err(dbg)?;
        assert_eq!(failed, StartDecision::Blocked(BlockReason::ParentFailed));
        let cancelled = coordinator
            .on_parent_result("post-build", &parent(ParentStatus::Cancelled, "eval-c")?)
            .map_err(dbg)?;
        assert_eq!(
            cancelled,
            StartDecision::Blocked(BlockReason::ParentCancelled)
        );
        assert_eq!(
            coordinator.logical_start_count(),
            0,
            "require_green={require_green}"
        );
    }
    Ok(())
}

#[test]
fn contradictory_parent_reports_are_refused_and_remembered_across_restart() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    {
        let mut coordinator = open_with(vec![main_ci()?, dependent(true)?], &path)?;
        let blocked = coordinator
            .on_parent_result("post-build", &parent(ParentStatus::Failed, "eval-1")?)
            .map_err(dbg)?;
        assert_eq!(blocked, StartDecision::Blocked(BlockReason::ParentFailed));
    }
    let mut restarted = open_with(vec![main_ci()?, dependent(true)?], &path)?;
    // A late "succeeded" for the same evaluation must not unblock the dependent.
    let error = restarted
        .on_parent_result("post-build", &parent(ParentStatus::Succeeded, "eval-1")?)
        .err()
        .ok_or("contradictory parent result was accepted")?;
    assert_eq!(code(&error), "parent_result_conflict");
    assert_eq!(restarted.logical_start_count(), 0);
    // The identical failure is idempotent.
    let again = restarted
        .on_parent_result("post-build", &parent(ParentStatus::Failed, "eval-1")?)
        .map_err(dbg)?;
    assert_eq!(again, StartDecision::Blocked(BlockReason::ParentFailed));
    Ok(())
}

#[test]
fn dependent_rejects_wrong_upstream_wrong_kind_and_unknown_upstream_config() -> Result<(), String> {
    let mut coordinator =
        TriggerCoordinator::open(vec![main_ci()?, dependent(true)?], None).map_err(dbg)?;
    let mut foreign = parent(ParentStatus::Succeeded, "eval-1")?;
    foreign.upstream_scheduler = SchedulerId::new("someone-else").map_err(dbg)?;
    let error = coordinator
        .on_parent_result("post-build", &foreign)
        .err()
        .ok_or("parent from another upstream accepted")?;
    assert_eq!(code(&error), "upstream_scheduler_mismatch");

    let wrong_kind = coordinator
        .on_parent_result("main-ci", &parent(ParentStatus::Succeeded, "eval-1")?)
        .err()
        .ok_or("parent result accepted by a branch scheduler")?;
    assert_eq!(code(&wrong_kind), "scheduler_kind_mismatch");
    assert_eq!(coordinator.logical_start_count(), 0);

    let dangling = TriggerCoordinator::open(vec![dependent(true)?], None)
        .err()
        .ok_or("dependent with an unconfigured upstream was opened")?;
    assert_eq!(code(&dangling), "unknown_upstream_scheduler");
    Ok(())
}

// ---- scheduled windows ----------------------------------------------------

#[test]
fn periodic_windows_fire_once_and_first_sight_never_backfills() -> Result<(), String> {
    let mut coordinator = TriggerCoordinator::open(vec![periodic("skip")?], None).map_err(dbg)?;
    let base = 100 * HOUR;
    let first = coordinator.tick(base).map_err(dbg)?;
    assert!(
        first.admissions.is_empty(),
        "first observation must not backfill"
    );

    let report = coordinator.tick(base + HOUR + 5).map_err(dbg)?;
    assert_eq!(report.admissions.len(), 1);
    let admission = report.admissions.first().ok_or("missing admission")?;
    assert_eq!(admission.window_epoch_secs, base + HOUR);
    assert!(matches!(admission.decision, StartDecision::Admitted(_)));

    let idle = coordinator.tick(base + HOUR + 30).map_err(dbg)?;
    assert!(idle.admissions.is_empty());
    assert_eq!(coordinator.logical_start_count(), 1);
    Ok(())
}

#[test]
fn missed_windows_follow_policy_across_a_restart() -> Result<(), String> {
    let base = 100 * HOUR;
    for (policy, expected_starts, expected_skipped) in
        [("skip", 0_usize, 5_u64), ("catch_up_latest", 1, 4)]
    {
        let dir = tempfile::tempdir().map_err(dbg)?;
        let path = dir.path().join("state.json");
        {
            let mut coordinator = open_with(vec![periodic(policy)?], &path)?;
            coordinator.tick(base).map_err(dbg)?;
        }
        // The daemon was down for five windows and wakes half-way into the sixth.
        let mut restarted = open_with(vec![periodic(policy)?], &path)?;
        let report = restarted.tick(base + 5 * HOUR + HOUR / 2).map_err(dbg)?;
        assert_eq!(report.admissions.len(), expected_starts, "{policy}");
        assert_eq!(report.skipped_windows, expected_skipped, "{policy}");
        if let Some(admission) = report.admissions.first() {
            assert_eq!(admission.window_epoch_secs, base + 5 * HOUR);
        }
        // A second restart replays the persisted mark: nothing fires twice.
        drop(restarted);
        let mut again = open_with(vec![periodic(policy)?], &path)?;
        let repeat = again.tick(base + 5 * HOUR + HOUR / 2).map_err(dbg)?;
        assert!(repeat.admissions.is_empty(), "{policy}");
        assert_eq!(again.logical_start_count(), expected_starts, "{policy}");
    }
    Ok(())
}

#[test]
fn clock_regression_leaves_the_scheduler_untouched() -> Result<(), String> {
    let mut coordinator = TriggerCoordinator::open(vec![periodic("skip")?], None).map_err(dbg)?;
    coordinator.tick(100 * HOUR).map_err(dbg)?;
    let report = coordinator.tick(100 * HOUR - 10).map_err(dbg)?;
    assert_eq!(report.clock_regressions, vec!["hourly".to_owned()]);
    assert!(report.admissions.is_empty());
    Ok(())
}

#[test]
fn next_due_is_the_earliest_window_across_schedulers() -> Result<(), String> {
    let day = 24 * HOUR;
    let coordinator =
        TriggerCoordinator::open(vec![periodic("skip")?, nightly(0)?], None).map_err(dbg)?;
    let now = 1000 * day + 30 * 60;
    // Next hourly boundary (+30 min) precedes the 02:00 nightly window.
    assert_eq!(coordinator.next_scheduled_due(now), Some(1000 * day + HOUR));
    // Only the nightly: 01:00 UTC with a +02:00 zone means 02:00 local = 00:00 UTC.
    let nightly_only = TriggerCoordinator::open(vec![nightly(120)?], None).map_err(dbg)?;
    assert_eq!(
        nightly_only.next_scheduled_due(1000 * day + HOUR),
        Some(1001 * day),
    );
    let none = TriggerCoordinator::open(vec![main_ci()?], None).map_err(dbg)?;
    assert_eq!(none.next_scheduled_due(now), None);
    Ok(())
}

// ---- persisted state and configuration ------------------------------------

#[test]
fn corrupt_or_foreign_state_fails_closed() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    std::fs::write(&path, b"{ not json").map_err(dbg)?;
    let error = TriggerCoordinator::open(vec![main_ci()?], Some(StateFile::new(path.clone())))
        .err()
        .ok_or("corrupt state was accepted")?;
    assert!(matches!(error, TriggerError::State(_)));

    std::fs::write(&path, br#"{"schema":99}"#).map_err(dbg)?;
    let error = TriggerCoordinator::open(vec![main_ci()?], Some(StateFile::new(path.clone())))
        .err()
        .ok_or("future schema was accepted")?;
    assert!(matches!(error, TriggerError::State(_)));
    Ok(())
}

#[test]
fn persisting_leaves_no_temp_file_behind() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_with(vec![main_ci()?], &path)?;
    coordinator.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
    coordinator.poll_ref(&change(REV_B)?, &[]).map_err(dbg)?;
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .map_err(dbg)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["state.json".to_owned()]);
    Ok(())
}

#[test]
fn duplicate_or_invalid_scheduler_definitions_are_refused() -> Result<(), String> {
    let duplicate = TriggerCoordinator::open(vec![main_ci()?, main_ci()?], None)
        .err()
        .ok_or("duplicate scheduler ids accepted")?;
    assert_eq!(code(&duplicate), "duplicate_scheduler");
    let invalid = definition(serde_json::json!({
        "id": "bad", "rule": { "kind": "single_branch", "branch": "has space" },
    }))?;
    let error = TriggerCoordinator::open(vec![invalid], None)
        .err()
        .ok_or("invalid definition accepted")?;
    assert_eq!(code(&error), "invalid_single_branch");
    Ok(())
}

#[test]
fn runtime_config_parses_and_rejects_unsafe_declarations() -> Result<(), String> {
    let valid = serde_json::json!({
        "schedulers": [{ "id": "main-ci", "rule": { "kind": "single_branch", "branch": "main" } }],
        "pollers": [{
            "repository": "OnixResearch/kiln",
            "remote": "https://example.invalid/kiln.git",
            "ref_name": "refs/heads/main",
            "interval_ms": 30_000,
            "schedulers": ["main-ci"],
        }],
    });
    let config = TriggerRuntimeConfig::from_json(valid.to_string().as_bytes())?;
    assert_eq!(config.pollers.len(), 1);

    let rejected = |document: serde_json::Value| -> Result<String, String> {
        TriggerRuntimeConfig::from_json(document.to_string().as_bytes())
            .err()
            .ok_or_else(|| "unsafe configuration was accepted".to_owned())
    };
    let with_poller = |key: &str, replacement: serde_json::Value| -> Result<String, String> {
        let mut document = valid.clone();
        let poller = document
            .pointer_mut("/pollers/0")
            .and_then(serde_json::Value::as_object_mut)
            .ok_or("poller missing")?;
        poller.insert(key.to_owned(), replacement);
        rejected(document)
    };
    with_poller("remote", "--upload-pack=evil".into())?;
    with_poller("ref_name", "main".into())?;
    with_poller("interval_ms", 10.into())?;
    with_poller("schedulers", serde_json::json!(["ghost"]))?;
    with_poller("surprise", true.into())?;
    let mut duplicated = valid.clone();
    let pollers = duplicated
        .pointer_mut("/pollers")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("pollers missing")?;
    let first = pollers.first().cloned().ok_or("poller missing")?;
    pollers.push(first);
    rejected(duplicated)?;
    assert!(TriggerRuntimeConfig::from_json(b"{ nope").is_err());

    let dir = tempfile::tempdir().map_err(dbg)?;
    assert_eq!(
        TriggerRuntimeConfig::load(&dir.path().join("absent.json"))?,
        None
    );
    Ok(())
}

// ---- actor + poller integration -------------------------------------------

fn fixed_clock() -> u64 {
    1_800_000_000_000
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(dbg)
}

#[test]
fn actor_serialises_deliveries_and_counts_outcomes() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let coordinator = open_with(vec![main_ci()?, force_deploy()?, dependent(true)?], &path)?;
    let status = Arc::new(ControlPlaneStatus::new(fixed_clock()));
    let actor = spawn_actor(coordinator, fixed_clock, Some(Arc::clone(&status)))?;
    let handle = actor.handle();
    let rt = runtime()?;
    rt.block_on(async {
        let hook = handle
            .deliver_webhook("d-1".to_owned(), change(REV_A)?)
            .await
            .map_err(dbg)?;
        assert!(matches!(
            decision_for(&hook, "main-ci")?,
            StartDecision::Admitted(_)
        ));
        let polled = handle
            .poll_ref(change(REV_A)?, Vec::new())
            .await
            .map_err(dbg)?;
        assert!(matches!(
            decision_for(&polled, "main-ci")?,
            StartDecision::Deduplicated { .. }
        ));
        let invalid = handle
            .submit_force("force-deploy".to_owned(), force("n-1", &[])?)
            .await
            .err()
            .ok_or("invalid force accepted through the actor")?;
        assert_eq!(code(&invalid), "missing_required_force_param");
        let blocked = handle
            .on_parent_result(
                "post-build".to_owned(),
                parent(ParentStatus::Cancelled, "eval-1")?,
            )
            .await
            .map_err(dbg)?;
        assert_eq!(
            blocked,
            StartDecision::Blocked(BlockReason::ParentCancelled)
        );
        Ok::<(), String>(())
    })?;
    let snapshot = status.snapshot(fixed_clock());
    assert_eq!(at(&snapshot, "/ci_triggers/admitted"), 1);
    assert_eq!(at(&snapshot, "/ci_triggers/deduplicated"), 1);
    assert_eq!(at(&snapshot, "/ci_triggers/blocked"), 1);
    assert_eq!(at(&snapshot, "/ci_triggers/rejected"), 1);

    actor.shutdown()?;
    let stopped = rt.block_on(handle.deliver_webhook("d-2".to_owned(), change(REV_B)?));
    assert_eq!(stopped.err(), Some(TriggerError::Stopped));
    Ok(())
}

#[derive(Debug)]
struct FixedObserver(Result<Option<String>, String>);

impl RefObserver for FixedObserver {
    fn observe(
        &self,
        _remote: &str,
        _ref_name: &str,
        _cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>, String> {
        self.0.clone()
    }
}

fn target() -> PollTarget {
    PollTarget {
        repository: "OnixResearch/kiln".to_owned(),
        remote: "unused".to_owned(),
        ref_name: "refs/heads/main".to_owned(),
        interval_ms: 20,
        schedulers: vec!["main-ci".to_owned()],
    }
}

async fn wait_until(
    status: &ControlPlaneStatus,
    ready: impl Fn(&serde_json::Value) -> bool,
) -> Result<serde_json::Value, String> {
    for _ in 0..200 {
        let snapshot = status.snapshot(fixed_clock());
        if ready(&snapshot) {
            return Ok(snapshot);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err("condition not reached in time".to_owned())
}

#[test]
fn poller_task_starts_each_revision_once_and_survives_observer_errors() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let coordinator = open_with(vec![main_ci()?], &dir.path().join("state.json"))?;
    let status = Arc::new(ControlPlaneStatus::new(fixed_clock()));
    let actor = spawn_actor(coordinator, fixed_clock, Some(Arc::clone(&status)))?;
    let rt = runtime()?;
    rt.block_on(async {
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let good = tokio::spawn(super::run_poller(
            target(),
            Arc::new(FixedObserver(Ok(Some(REV_C.to_owned())))),
            actor.handle(),
            stop_rx.clone(),
            Arc::clone(&status),
            fixed_clock,
        ));
        let snapshot = wait_until(&status, |value| at(value, "/ci_triggers/admitted") == 1).await?;
        // Many more polls of the unchanged revision start nothing.
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let later = status.snapshot(fixed_clock());
        assert_eq!(at(&later, "/ci_triggers/admitted"), 1, "{snapshot}");
        assert_eq!(at(&later, "/ci_triggers/deduplicated"), 0, "{later}");

        let failing = tokio::spawn(super::run_poller(
            target(),
            Arc::new(FixedObserver(Err("remote unreachable".to_owned()))),
            actor.handle(),
            stop_rx,
            Arc::clone(&status),
            fixed_clock,
        ));
        wait_until(&status, |value| {
            at(value, "/ci_triggers/poll_errors").as_u64().unwrap_or(0) >= 1
        })
        .await?;
        if stop_tx.send(true).is_err() {
            return Err("pollers exited before shutdown".to_owned());
        }
        good.await.map_err(dbg)?;
        failing.await.map_err(dbg)?;
        Ok::<(), String>(())
    })?;
    actor.shutdown()?;
    Ok(())
}

// ---- bounded retention and compaction -------------------------------------

/// Small bound so the tests drive deliveries far past capacity cheaply.
const TEST_CAPACITY: usize = 8;

fn revision(n: usize) -> String {
    format!("{n:040x}")
}

fn open_capped(
    definitions: Vec<SchedulerDefinition>,
    path: &std::path::Path,
) -> Result<TriggerCoordinator, String> {
    open_coordinator(definitions, path, Some(TEST_CAPACITY))
}

fn is_admitted(decision: &StartDecision) -> bool {
    matches!(decision, StartDecision::Admitted(_))
}

#[test]
fn ledger_compacts_past_capacity_and_keeps_admitting_across_restarts() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let total = TEST_CAPACITY * 6;
    let mut coordinator = open_capped(vec![main_ci()?], &path)?;
    for n in 0..total {
        let decisions = coordinator
            .poll_ref(&change(&revision(n))?, &[])
            .map_err(|error| format!("delivery {n} refused: {error}"))?;
        assert!(is_admitted(decision_for(&decisions, "main-ci")?), "{n}");
        assert!(coordinator.logical_start_count() <= TEST_CAPACITY, "{n}");
    }

    // The persisted snapshot is itself bounded and keeps the cursor.
    let state = StateFile::new(path.clone()).load().map_err(dbg)?;
    assert!(state.journal.len() <= TEST_CAPACITY * 4);
    let last = revision(total - 1);
    assert_eq!(
        state
            .cursors
            .first()
            .map(|cursor| cursor.last_seen_revision.as_str()),
        Some(last.as_str())
    );
    drop(coordinator);

    // A restarted daemon replays the compacted snapshot and is not wedged.
    let mut restarted = open_capped(vec![main_ci()?], &path)?;
    assert!(restarted.logical_start_count() <= TEST_CAPACITY);
    let unchanged = restarted.poll_ref(&change(&last)?, &[]).map_err(dbg)?;
    assert_eq!(
        decision_for(&unchanged, "main-ci")?,
        &StartDecision::NoChange,
        "the cursor survived compaction and the restart"
    );
    for n in total..total + TEST_CAPACITY * 3 {
        let decisions = restarted
            .poll_ref(&change(&revision(n))?, &[])
            .map_err(|error| format!("post-restart delivery {n} refused: {error}"))?;
        assert!(is_admitted(decision_for(&decisions, "main-ci")?), "{n}");
    }
    // Recent idempotency keys are preserved: a webhook for the newest
    // revision converges instead of starting a second run.
    let newest = revision(total + TEST_CAPACITY * 3 - 1);
    let hook = restarted
        .deliver_webhook("late-hook", &change(&newest)?)
        .map_err(dbg)?;
    assert!(
        matches!(
            decision_for(&hook, "main-ci")?,
            StartDecision::Deduplicated { .. }
        ),
        "{hook:?}"
    );
    Ok(())
}

#[test]
fn journal_compacts_when_one_start_collects_many_origins() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_capped(vec![main_ci()?], &path)?;
    // Every webhook delivery id is a new origin and a new journal entry for
    // the same logical start; far more than the journal bound must keep working.
    for n in 0..TEST_CAPACITY * 4 * 3 {
        let decisions = coordinator
            .deliver_webhook(&format!("delivery-{n}"), &change(REV_A)?)
            .map_err(|error| format!("delivery {n} refused: {error}"))?;
        let decision = decision_for(&decisions, "main-ci")?;
        assert_eq!(is_admitted(decision), n == 0, "{n}: {decision:?}");
    }
    let state = StateFile::new(path).load().map_err(dbg)?;
    assert!(state.journal.len() <= TEST_CAPACITY * 4);
    assert_eq!(coordinator.logical_start_count(), 1);
    Ok(())
}

#[test]
fn parent_results_compact_instead_of_wedging_dependent_schedulers() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let mut coordinator = open_capped(vec![main_ci()?, dependent(true)?], &path)?;
    for n in 0..TEST_CAPACITY * 3 {
        let blocked = coordinator
            .on_parent_result(
                "post-build",
                &parent(ParentStatus::Failed, &format!("eval-{n}"))?,
            )
            .map_err(|error| format!("parent {n} refused: {error}"))?;
        assert_eq!(blocked, StartDecision::Blocked(BlockReason::ParentFailed));
    }
    let state = StateFile::new(path).load().map_err(dbg)?;
    assert!(state.parent_results.len() <= TEST_CAPACITY);
    // A retained parent record still detects a contradictory report.
    let newest = format!("eval-{}", TEST_CAPACITY * 3 - 1);
    let conflict = coordinator
        .on_parent_result("post-build", &parent(ParentStatus::Succeeded, &newest)?)
        .err()
        .ok_or("a contradictory parent report was accepted")?;
    assert_eq!(code(&conflict), "parent_result_conflict");
    Ok(())
}

// ---- admitted-start work sink ---------------------------------------------

#[derive(Debug, Default)]
struct RecordingSink {
    admitted: std::sync::Mutex<Vec<(String, String, Option<String>)>>,
    failing: std::sync::atomic::AtomicBool,
}

impl super::StartSink for RecordingSink {
    fn admit(&self, work: &super::StartWork) -> Result<(), String> {
        if self.failing.load(std::sync::atomic::Ordering::Acquire) {
            return Err("queue unavailable".to_owned());
        }
        self.admitted
            .lock()
            .map_err(|_| "sink poisoned".to_owned())?
            .push((
                work.scheduler.clone(),
                work.start.logical_start_id.as_str().to_owned(),
                work.repository.clone(),
            ));
        Ok(())
    }
}

#[test]
fn sink_sees_each_new_start_once_and_a_refusal_records_nothing() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let path = dir.path().join("state.json");
    let sink = Arc::new(RecordingSink::default());
    let mut coordinator = open_with(vec![main_ci()?], &path)?.with_start_sink(sink.clone());

    sink.failing
        .store(true, std::sync::atomic::Ordering::Release);
    let refused = coordinator
        .poll_ref(&change(REV_A)?, &[])
        .err()
        .ok_or("a refused work admission was acknowledged")?;
    assert!(
        matches!(refused, TriggerError::WorkAdmission(_)),
        "{refused:?}"
    );
    assert!(
        coordinator
            .poller_cursor(&repository()?, "refs/heads/main")
            .is_none(),
        "a refused start must not advance the poller cursor"
    );
    assert_eq!(
        StateFile::new(path.clone())
            .load()
            .map_err(dbg)?
            .journal
            .len(),
        0
    );

    // The poller's next observation of the same revision retries and succeeds.
    sink.failing
        .store(false, std::sync::atomic::Ordering::Release);
    let decisions = coordinator.poll_ref(&change(REV_A)?, &[]).map_err(dbg)?;
    let StartDecision::Admitted(start) = decision_for(&decisions, "main-ci")? else {
        return Err("the retried start was not admitted".to_owned());
    };
    // Replays converge: neither a dedup webhook nor a restart re-sends it.
    coordinator
        .deliver_webhook("hook-1", &change(REV_A)?)
        .map_err(dbg)?;
    drop(coordinator);
    let mut restarted = open_with(vec![main_ci()?], &path)?.with_start_sink(sink.clone());
    restarted
        .deliver_webhook("hook-2", &change(REV_A)?)
        .map_err(dbg)?;

    let seen = sink.admitted.lock().map_err(dbg)?.clone();
    assert_eq!(
        seen,
        vec![(
            "main-ci".to_owned(),
            start.logical_start_id.as_str().to_owned(),
            Some("OnixResearch/kiln".to_owned()),
        )]
    );
    Ok(())
}

// ---- work targets ---------------------------------------------------------

#[test]
fn schedulers_without_a_repository_source_need_a_work_target() -> Result<(), String> {
    let hourly = serde_json::json!({
        "id": "hourly",
        "rule": { "kind": "periodic", "schedule": {
            "interval_seconds": HOUR, "timezone": utc(), "missed_tick_policy": "skip",
        } },
    });
    let refused = TriggerRuntimeConfig::from_json(
        serde_json::json!({ "schedulers": [hourly.clone()] })
            .to_string()
            .as_bytes(),
    )
    .err()
    .ok_or("a tick scheduler without a work target was accepted")?;
    assert!(refused.contains("work_targets"), "{refused}");

    let accepted = TriggerRuntimeConfig::from_json(
        serde_json::json!({
            "schedulers": [hourly.clone()],
            "work_targets": [{ "scheduler": "hourly", "repository": "OnixResearch/kiln" }],
        })
        .to_string()
        .as_bytes(),
    )?;
    assert_eq!(accepted.work_targets.len(), 1);
    assert_eq!(
        accepted.work_targets.first().map(|target| target.priority),
        Some(100)
    );

    for bad in [
        serde_json::json!({ "scheduler": "ghost", "repository": "a/b" }),
        serde_json::json!({ "scheduler": "hourly", "repository": "a/b", "priority": 0 }),
        serde_json::json!({ "scheduler": "hourly", "repository": "a/b", "budget_attempts": 11 }),
    ] {
        TriggerRuntimeConfig::from_json(
            serde_json::json!({ "schedulers": [hourly.clone()], "work_targets": [bad] })
                .to_string()
                .as_bytes(),
        )
        .err()
        .ok_or("an unsafe work target was accepted")?;
    }
    Ok(())
}

// ---- poller shutdown ------------------------------------------------------

#[derive(Debug)]
struct HangingObserver {
    started: std::sync::atomic::AtomicBool,
}

impl RefObserver for HangingObserver {
    fn observe(
        &self,
        _remote: &str,
        _ref_name: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Option<String>, String> {
        self.started
            .store(true, std::sync::atomic::Ordering::Release);
        // Stand-in for a `git ls-remote` that would otherwise run for 30 s.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !cancel.load(std::sync::atomic::Ordering::Acquire)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("cancelled".to_owned())
    }
}

#[test]
fn poller_shutdown_cancels_an_in_flight_probe_promptly() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let coordinator = open_with(vec![main_ci()?], &dir.path().join("state.json"))?;
    let status = Arc::new(ControlPlaneStatus::new(fixed_clock()));
    let actor = spawn_actor(coordinator, fixed_clock, Some(Arc::clone(&status)))?;
    let observer = Arc::new(HangingObserver {
        started: std::sync::atomic::AtomicBool::new(false),
    });
    let rt = runtime()?;
    let began = std::time::Instant::now();
    rt.block_on(async {
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let poller = tokio::spawn(super::run_poller(
            target(),
            observer.clone(),
            actor.handle(),
            stop_rx,
            Arc::clone(&status),
            fixed_clock,
        ));
        for _ in 0..500 {
            if observer.started.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        if !observer.started.load(std::sync::atomic::Ordering::Acquire) {
            return Err("the probe never started".to_owned());
        }
        if stop_tx.send(true).is_err() {
            return Err("the poller exited before shutdown".to_owned());
        }
        poller.await.map_err(dbg)
    })?;
    assert!(
        began.elapsed() < std::time::Duration::from_secs(10),
        "shutdown waited out the hanging probe"
    );
    actor.shutdown()?;
    Ok(())
}
