use super::*;
use crate::monorepo::{ChangedFallback, ChangedFiles};
use crate::types::{AttemptId, CoreResult, Diagnostic, EvaluationId, ExternalRef};
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

fn sched_id(s: &str) -> SchedulerId {
    SchedulerId::new(s).unwrap_or_else(|_| unreachable!())
}

fn alias(s: &str) -> Alias {
    Alias::new(s).unwrap_or_else(|_| unreachable!())
}

fn cand(s: &str) -> CandidateId {
    CandidateId::new(s).unwrap_or_else(|_| unreachable!())
}

fn eval_id(s: &str) -> EvaluationId {
    EvaluationId::new(s).unwrap_or_else(|_| unreachable!())
}

fn attempt(s: &str) -> AttemptId {
    AttemptId::new(s).unwrap_or_else(|_| unreachable!())
}

fn ext_ref(s: &str) -> ExternalRef {
    ExternalRef::new("github", "repository", s).unwrap_or_else(|_| unreachable!())
}

// r[verify kiln.ci.sched.taxonomy]
// r[verify kiln.ci.sched.taxonomy.scenario]
#[test]
fn missed_nightly_ticks_respect_skip_vs_catch_up_latest_and_timezone() -> CoreResult<()> {
    // 2026-01-01 00:00:00 UTC is Thursday (day 20454 since 1970-01-01).
    let base_day_utc: u64 = 20_454 * SECONDS_PER_DAY;
    let last_observed = base_day_utc + 2 * SECONDS_PER_HOUR; // Day 0 02:00 UTC
    // Jump ahead 3 days + 3 hours -> Day 3 05:00 UTC (missed Day 1, Day 2, Day 3 at 02:00 UTC).
    let now_offline_return = base_day_utc + 3 * SECONDS_PER_DAY + 5 * SECONDS_PER_HOUR;

    let skip_nightly = NightlySchedule {
        hour: 2,
        minute: 0,
        day_of_week_mask: ALL_DAYS_OF_WEEK_MASK,
        timezone: TimeZoneSpec::utc(),
        missed_tick_policy: MissedTickPolicy::Skip,
    };
    let skip_decision = evaluate_nightly_ticks(&skip_nightly, last_observed, now_offline_return)?;
    assert!(skip_decision.due_windows.is_empty());
    assert_eq!(skip_decision.skipped_windows, 3);

    let catchup_nightly = NightlySchedule {
        missed_tick_policy: MissedTickPolicy::CatchUpLatest,
        ..skip_nightly.clone()
    };
    let catchup_decision =
        evaluate_nightly_ticks(&catchup_nightly, last_observed, now_offline_return)?;
    assert_eq!(
        catchup_decision.due_windows,
        vec![base_day_utc + 3 * SECONDS_PER_DAY + 2 * SECONDS_PER_HOUR]
    );
    assert_eq!(catchup_decision.skipped_windows, 2);

    // On-time evaluation right at Day 1 02:00 UTC triggers even under Skip.
    let on_time = base_day_utc + SECONDS_PER_DAY + 2 * SECONDS_PER_HOUR + 15;
    let on_time_decision = evaluate_nightly_ticks(&skip_nightly, last_observed, on_time)?;
    assert_eq!(
        on_time_decision.due_windows,
        vec![base_day_utc + SECONDS_PER_DAY + 2 * SECONDS_PER_HOUR]
    );
    assert_eq!(on_time_decision.skipped_windows, 0);

    // Explicit non-UTC offset: UTC-05:00 -> 02:00 local == 07:00 UTC.
    let est_nightly = NightlySchedule {
        hour: 2,
        minute: 0,
        day_of_week_mask: ALL_DAYS_OF_WEEK_MASK,
        timezone: TimeZoneSpec {
            iana_label: String::from("America/New_York"),
            utc_offset_minutes: -300,
        },
        missed_tick_policy: MissedTickPolicy::CatchUpLatest,
    };
    let est_decision = evaluate_nightly_ticks(
        &est_nightly,
        base_day_utc,
        base_day_utc + 8 * SECONDS_PER_HOUR,
    )?;
    assert_eq!(
        est_decision.due_windows,
        vec![base_day_utc + 7 * SECONDS_PER_HOUR]
    );

    // Negative: clock regression rejected.
    assert!(evaluate_nightly_ticks(&skip_nightly, now_offline_return, last_observed).is_err());
    Ok(())
}

// r[verify kiln.ci.sched.taxonomy]
#[test]
fn periodic_schedule_handles_skip_and_catch_up_latest() -> CoreResult<()> {
    let periodic_catchup = PeriodicSchedule {
        interval_seconds: 3600,
        timezone: TimeZoneSpec::utc(),
        missed_tick_policy: MissedTickPolicy::CatchUpLatest,
    };
    let decision = evaluate_periodic_ticks(&periodic_catchup, 3600, 3600 * 5 + 300)?;
    assert_eq!(decision.due_windows, vec![3600 * 5]);
    assert_eq!(decision.skipped_windows, 3);

    let periodic_skip = PeriodicSchedule {
        missed_tick_policy: MissedTickPolicy::Skip,
        ..periodic_catchup
    };
    let skipped = evaluate_periodic_ticks(&periodic_skip, 3600, 3600 * 5 + 300)?;
    assert!(skipped.due_windows.is_empty());
    assert_eq!(skipped.skipped_windows, 4);
    Ok(())
}

// r[verify kiln.ci.sched.taxonomy]
// r[verify kiln.ci.sched.taxonomy.scenario]
#[test]
fn poller_and_webhook_deliveries_converge_to_one_logical_start() -> CoreResult<()> {
    let mut ledger = LogicalStartLedger::new(64)?;
    let scheduler = sched_id("main-branch");
    let dedup = DedupKey::derive(
        scheduler,
        DedupWindowOrRev::Revision {
            revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        },
    )?;
    let candidate = cand("cand-rev-1");

    // 1. Webhook arrives first.
    let first = ledger.admit_start(LogicalStartRequest {
        dedup_key: dedup.clone(),
        candidate_id: candidate.clone(),
        origin: DeliveryOrigin::Webhook {
            delivery_id: String::from("gh-delivery-101"),
        },
        capability_tier: CapabilityTier::TrustedCanonical,
    })?;
    let admitted_id = match first {
        StartAdmissionOutcome::Admitted(record) => record.logical_start_id,
        StartAdmissionOutcome::Deduplicated { .. } => {
            return Err(Diagnostic::new("test", "test", "expected first admission"));
        }
    };

    // 2. Poller observes the same revision with cursor sequence 1 -> deduplicated!
    let repo = ext_ref("github:OnixResearch/kiln");
    let second = ledger.admit_start(LogicalStartRequest {
        dedup_key: dedup.clone(),
        candidate_id: candidate.clone(),
        origin: DeliveryOrigin::Poller {
            cursor: PollerCursor {
                repository: repo.clone(),
                ref_name: String::from("refs/heads/main"),
                last_seen_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
                sequence: 1,
            },
        },
        capability_tier: CapabilityTier::TrustedCanonical,
    })?;
    assert_eq!(
        second,
        StartAdmissionOutcome::Deduplicated {
            logical_start_id: admitted_id.clone(),
            observed_origins: 2,
        }
    );
    assert_eq!(ledger.len(), 1);
    assert_eq!(
        ledger
            .poller_cursor(&repo, "refs/heads/main")
            .map(|c| c.sequence),
        Some(1)
    );

    // Negative: poller cursor sequence regression is rejected.
    let regressed = ledger.advance_poller_cursor(PollerCursor {
        repository: repo,
        ref_name: String::from("refs/heads/main"),
        last_seen_revision: String::from("0123456789abcdef0123456789abcdef01234567"),
        sequence: 0,
    });
    assert!(regressed.is_err());

    // Negative: duplicate dedup key with a conflicting CandidateId fails closed.
    let conflict = ledger.admit_start(LogicalStartRequest {
        dedup_key: dedup,
        candidate_id: cand("cand-conflicting"),
        origin: DeliveryOrigin::Webhook {
            delivery_id: String::from("gh-delivery-102"),
        },
        capability_tier: CapabilityTier::TrustedCanonical,
    });
    assert_eq!(
        conflict.err().map(|d| d.code),
        Some(String::from("dedup_candidate_conflict"))
    );
    Ok(())
}

// r[verify kiln.ci.sched.taxonomy]
#[test]
fn force_schema_admits_typed_params_and_rejects_unknown_or_mistyped() -> CoreResult<()> {
    let schema = ForceParamSchema {
        params: vec![
            ForceParamSpec {
                name: String::from("profile"),
                param_type: ForceParamType::Choice {
                    allowed: vec![String::from("debug"), String::from("release")],
                },
                required: true,
                default: Some(ForceParamValue::Choice(String::from("release"))),
            },
            ForceParamSpec {
                name: String::from("parallelism"),
                param_type: ForceParamType::Int {
                    min: Some(1),
                    max: Some(64),
                },
                required: true,
                default: None,
            },
            ForceParamSpec {
                name: String::from("clean_cache"),
                param_type: ForceParamType::Bool,
                required: false,
                default: Some(ForceParamValue::Bool(false)),
            },
        ],
    };
    schema.admit()?;

    let mut valid_inputs = BTreeMap::new();
    valid_inputs.insert(String::from("parallelism"), ForceParamValue::Int(8));
    let resolved = schema.validate_inputs(&valid_inputs)?;
    assert_eq!(
        resolved.get("profile"),
        Some(&ForceParamValue::Choice(String::from("release")))
    );
    assert_eq!(resolved.get("parallelism"), Some(&ForceParamValue::Int(8)));
    assert_eq!(
        resolved.get("clean_cache"),
        Some(&ForceParamValue::Bool(false))
    );

    // Unknown param rejected.
    let mut unknown = valid_inputs.clone();
    unknown.insert(String::from("evil_extra"), ForceParamValue::Bool(true));
    assert_eq!(
        schema.validate_inputs(&unknown).err().map(|d| d.code),
        Some(String::from("unknown_force_param"))
    );

    // Mistyped param rejected.
    let mut mistyped = BTreeMap::new();
    mistyped.insert(
        String::from("parallelism"),
        ForceParamValue::Text(String::from("8")),
    );
    assert_eq!(
        schema.validate_inputs(&mistyped).err().map(|d| d.code),
        Some(String::from("force_param_type_mismatch"))
    );

    // Out of range int rejected.
    let mut out_of_range = BTreeMap::new();
    out_of_range.insert(String::from("parallelism"), ForceParamValue::Int(128));
    assert_eq!(
        schema.validate_inputs(&out_of_range).err().map(|d| d.code),
        Some(String::from("force_param_above_max"))
    );

    // Missing required param with no default rejected.
    let empty = BTreeMap::new();
    assert_eq!(
        schema.validate_inputs(&empty).err().map(|d| d.code),
        Some(String::from("missing_required_force_param"))
    );
    Ok(())
}

// r[verify kiln.ci.sched.taxonomy]
#[test]
fn rebuild_vs_build_head_semantics_are_explicit() -> CoreResult<()> {
    // Rebuild reuses exact CandidateId with a fresh AttemptId and records parent_attempt_id.
    let rebuild = resolve_manual_action(&ManualTriggerAction::Rebuild {
        existing_candidate_id: cand("cand-42"),
        prior_attempt_id: attempt("att-1"),
        next_attempt_id: attempt("att-2"),
    })?;
    assert_eq!(rebuild.candidate_id, cand("cand-42"));
    assert_eq!(rebuild.attempt_id, attempt("att-2"));
    assert_eq!(rebuild.parent_attempt_id, Some(attempt("att-1")));
    assert!(rebuild.reused_candidate);
    assert!(!rebuild.created_new_candidate);

    // Negative: Rebuild reusing the exact same AttemptId fails closed.
    assert_eq!(
        resolve_manual_action(&ManualTriggerAction::Rebuild {
            existing_candidate_id: cand("cand-42"),
            prior_attempt_id: attempt("att-1"),
            next_attempt_id: attempt("att-1"),
        })
        .err()
        .map(|d| d.code),
        Some(String::from("rebuild_reuses_attempt_id"))
    );

    // BuildHead with a moved ref creates a new CandidateId.
    let moved = resolve_manual_action(&ManualTriggerAction::BuildHead {
        ref_name: String::from("refs/heads/main"),
        previous_candidate_id: Some(cand("cand-42")),
        resolved_head_revision: String::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        resolved_candidate_id: cand("cand-43"),
        next_attempt_id: attempt("att-3"),
    })?;
    assert_eq!(moved.candidate_id, cand("cand-43"));
    assert!(!moved.reused_candidate);
    assert!(moved.created_new_candidate);
    assert_eq!(moved.parent_attempt_id, None);
    Ok(())
}

// r[verify kiln.ci.sched.try_isolation]
// r[verify kiln.ci.sched.try_isolation.scenario]
#[test]
fn try_and_fork_runs_cannot_publish_or_authorize_production_effects() -> CoreResult<()> {
    let try_def = SchedulerDefinition {
        id: sched_id("try-builds"),
        rule: SchedulerRule::Try {
            max_patch_bytes: 1024 * 1024,
        },
    };
    let patch_digest = TryPatchDigest::from_patch_bytes(b"diff --git a/x b/x\n+hello\n");
    let admitted_try = admit_try_trigger(
        &try_def,
        &TryTriggerRequest {
            base_candidate_id: cand("cand-base-1"),
            patch_digest,
            patch_bytes_len: 27,
        },
    )?;
    assert_eq!(
        admitted_try.capability_tier,
        CapabilityTier::UntrustedTryOrFork
    );
    assert!(
        !admitted_try
            .capability_tier
            .may_obtain_publish_credentials()
    );
    assert!(
        !admitted_try
            .capability_tier
            .may_authorize_production_effects()
    );
    assert!(
        !admitted_try
            .capability_tier
            .execution_grants()
            .cache_publish
    );
    assert!(!admitted_try.capability_tier.execution_grants().secrets);

    // Even a non-Try scheduler on a fork derives UntrustedTryOrFork.
    let branch_rule = SchedulerRule::AnyBranch { filter: None };
    assert_eq!(
        derive_capability_tier(&branch_rule, true),
        CapabilityTier::UntrustedTryOrFork
    );
    assert_eq!(
        derive_capability_tier(&branch_rule, false),
        CapabilityTier::TrustedCanonical
    );

    // Step plan admission denies CachePublish and ProductionDeploy for Try/fork.
    for forbidden_effect in [
        StepEffectKind::CachePublish,
        StepEffectKind::ProductionDeploy,
        StepEffectKind::SecretAccess,
    ] {
        let plan = StepPlan {
            candidate_id: cand("cand-base-1"),
            capability_tier: admitted_try.capability_tier,
            steps: vec![StepNode {
                id: alias("step-effect"),
                kind: alias("deploy"),
                effect: forbidden_effect,
                depends_on: Vec::new(),
                inputs: Vec::new(),
                outputs: Vec::new(),
                retry_limit: 0,
            }],
        };
        assert!(admit_step_plan(&plan, None).is_err());
    }

    // Build/Test steps ARE admitted for Try/fork.
    let safe_plan = StepPlan {
        candidate_id: cand("cand-base-1"),
        capability_tier: admitted_try.capability_tier,
        steps: vec![StepNode {
            id: alias("build"),
            kind: alias("nix_build"),
            effect: StepEffectKind::Build,
            depends_on: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            retry_limit: 1,
        }],
    };
    assert!(admit_step_plan(&safe_plan, None).is_ok());
    Ok(())
}

// r[verify kiln.ci.sched.taxonomy]
#[test]
fn dependent_scheduler_binds_exact_parent_result_and_rejects_red_parent() -> CoreResult<()> {
    let dep_def = SchedulerDefinition {
        id: sched_id("release-deploy"),
        rule: SchedulerRule::Dependent {
            upstream_scheduler: sched_id("main-build"),
            require_green: true,
        },
    };
    let green = admit_dependent_trigger(
        &dep_def,
        &ParentResultIdentity {
            upstream_scheduler: sched_id("main-build"),
            evaluation_id: eval_id("eval-10"),
            candidate_id: cand("cand-10"),
            succeeded: true,
        },
    )?;
    assert_eq!(
        green.window_or_rev,
        DedupWindowOrRev::ParentResult {
            evaluation_id: eval_id("eval-10"),
            candidate_id: cand("cand-10"),
        }
    );

    let red = admit_dependent_trigger(
        &dep_def,
        &ParentResultIdentity {
            upstream_scheduler: sched_id("main-build"),
            evaluation_id: eval_id("eval-11"),
            candidate_id: cand("cand-11"),
            succeeded: false,
        },
    );
    assert_eq!(
        red.err().map(|d| d.code),
        Some(String::from("upstream_result_not_green"))
    );
    Ok(())
}

#[test]
fn step_dag_validates_typed_io_rejects_cycles_and_preserves_retry_lineage() -> CoreResult<()> {
    let valid_plan = StepPlan {
        candidate_id: cand("cand-99"),
        capability_tier: CapabilityTier::TrustedCanonical,
        steps: vec![
            StepNode {
                id: alias("eval"),
                kind: alias("nix_eval"),
                effect: StepEffectKind::ReadOnly,
                depends_on: Vec::new(),
                inputs: vec![StepInputBinding {
                    schema: StepPropertySchema {
                        name: String::from("flake_ref"),
                        property_type: StepPropertyType::Text,
                    },
                    source: StepInputSource::Constant {
                        value: StepPropertyValue::Text(String::from(".#checks")),
                    },
                }],
                outputs: vec![StepOutputBinding {
                    schema: StepPropertySchema {
                        name: String::from("drv_path"),
                        property_type: StepPropertyType::StorePath,
                    },
                }],
                retry_limit: 1,
            },
            StepNode {
                id: alias("build"),
                kind: alias("nix_build"),
                effect: StepEffectKind::Build,
                depends_on: vec![alias("eval")],
                inputs: vec![StepInputBinding {
                    schema: StepPropertySchema {
                        name: String::from("target_drv"),
                        property_type: StepPropertyType::StorePath,
                    },
                    source: StepInputSource::UpstreamOutput {
                        producer_step: alias("eval"),
                        output_name: String::from("drv_path"),
                    },
                }],
                outputs: Vec::new(),
                retry_limit: 2,
            },
        ],
    };
    let admitted = admit_step_plan(&valid_plan, None)?;
    assert_eq!(
        admitted.topological_order(),
        &[alias("eval"), alias("build")]
    );

    // Exercise execution, explicit cancellation, and attempt-lineage-preserving retry.
    let mut tracker = StepExecutionTracker::from_plan(admitted);
    // Cannot start `build` before `eval` succeeds.
    assert!(
        tracker
            .start_step(&alias("build"), attempt("att-b0"))
            .is_err()
    );

    tracker.start_step(&alias("eval"), attempt("att-e1"))?;
    tracker.complete_step(&alias("eval"), &attempt("att-e1"), true)?;

    tracker.start_step(&alias("build"), attempt("att-b1"))?;
    let cancelling = tracker.request_cancel(&alias("build"), CancelReason::Timeout)?;
    assert!(matches!(cancelling, StepExecutionState::Cancelling { .. }));
    tracker.acknowledge_cancel(&alias("build"), &attempt("att-b1"))?;
    assert!(matches!(
        tracker.state(&alias("build")),
        Some(StepExecutionState::Cancelled { .. })
    ));

    // Retry preserves candidate_id and parent_attempt_id = att-b1.
    tracker.retry_step(&alias("build"), attempt("att-b2"))?;
    tracker.complete_step(&alias("build"), &attempt("att-b2"), false)?;
    tracker.retry_step(&alias("build"), attempt("att-b3"))?;
    tracker.complete_step(&alias("build"), &attempt("att-b3"), true)?;

    // Third retry exceeds retry_limit=2 (max_attempts=3) even if it had failed.
    let lineage = tracker.lineage(&alias("build")).unwrap_or(&[]);
    assert_eq!(lineage.len(), 3);
    assert_eq!(
        lineage
            .first()
            .map(|r| (&r.attempt_id, &r.parent_attempt_id, r.attempt_number)),
        Some((&attempt("att-b1"), &None, 1))
    );
    assert_eq!(
        lineage
            .get(1)
            .map(|r| (&r.attempt_id, &r.parent_attempt_id, r.attempt_number)),
        Some((&attempt("att-b2"), &Some(attempt("att-b1")), 2))
    );
    assert_eq!(
        lineage
            .get(2)
            .map(|r| (&r.attempt_id, &r.parent_attempt_id, r.attempt_number)),
        Some((&attempt("att-b3"), &Some(attempt("att-b2")), 3))
    );

    // Negative: cycle rejected.
    let cyclic = StepPlan {
        candidate_id: cand("cand-cyc"),
        capability_tier: CapabilityTier::TrustedCanonical,
        steps: vec![
            StepNode {
                id: alias("a"),
                kind: alias("build"),
                effect: StepEffectKind::Build,
                depends_on: vec![alias("b")],
                inputs: Vec::new(),
                outputs: Vec::new(),
                retry_limit: 0,
            },
            StepNode {
                id: alias("b"),
                kind: alias("build"),
                effect: StepEffectKind::Build,
                depends_on: vec![alias("a")],
                inputs: Vec::new(),
                outputs: Vec::new(),
                retry_limit: 0,
            },
        ],
    };
    assert_eq!(
        admit_step_plan(&cyclic, None).err().map(|d| d.code),
        Some(String::from("step_plan_cycle"))
    );

    // Negative: type mismatch between upstream output (StorePath) and consumer input (Int).
    let mistyped = StepPlan {
        candidate_id: cand("cand-type"),
        capability_tier: CapabilityTier::TrustedCanonical,
        steps: vec![
            StepNode {
                id: alias("eval"),
                kind: alias("nix_eval"),
                effect: StepEffectKind::ReadOnly,
                depends_on: Vec::new(),
                inputs: Vec::new(),
                outputs: vec![StepOutputBinding {
                    schema: StepPropertySchema {
                        name: String::from("drv_path"),
                        property_type: StepPropertyType::StorePath,
                    },
                }],
                retry_limit: 0,
            },
            StepNode {
                id: alias("build"),
                kind: alias("nix_build"),
                effect: StepEffectKind::Build,
                depends_on: vec![alias("eval")],
                inputs: vec![StepInputBinding {
                    schema: StepPropertySchema {
                        name: String::from("count"),
                        property_type: StepPropertyType::Int,
                    },
                    source: StepInputSource::UpstreamOutput {
                        producer_step: alias("eval"),
                        output_name: String::from("drv_path"),
                    },
                }],
                outputs: Vec::new(),
                retry_limit: 0,
            },
        ],
    };
    assert_eq!(
        admit_step_plan(&mistyped, None).err().map(|d| d.code),
        Some(String::from("step_input_type_mismatch"))
    );
    Ok(())
}

#[test]
fn change_filter_evaluates_branch_author_and_path_rules() -> CoreResult<()> {
    let filter = ChangeFilterRule {
        branches: vec![String::from("main"), String::from("release/*")],
        paths: vec![String::from("crates/**")],
        authors: vec![String::from("alice"), String::from("bob")],
    };
    filter.admit()?;

    let mut files = BTreeSet::new();
    files.insert(String::from("crates/kiln-ci-core/src/lib.rs"));
    assert_eq!(
        filter.evaluate("main", "alice", &ChangedFiles::Exact(files.clone())),
        ChangeFilterMatch::Matched {
            paths_fallback: None
        }
    );
    assert_eq!(
        filter.evaluate("feature", "alice", &ChangedFiles::Exact(files.clone())),
        ChangeFilterMatch::Excluded {
            by: ChangeFilterExclusion::Branch
        }
    );
    assert_eq!(
        filter.evaluate("main", "mallory", &ChangedFiles::Exact(files)),
        ChangeFilterMatch::Excluded {
            by: ChangeFilterExclusion::Author
        }
    );
    let mut docs_only = BTreeSet::new();
    docs_only.insert(String::from("docs/readme.md"));
    assert_eq!(
        filter.evaluate("main", "alice", &ChangedFiles::Exact(docs_only)),
        ChangeFilterMatch::Excluded {
            by: ChangeFilterExclusion::Path
        }
    );
    assert_eq!(
        filter.evaluate(
            "main",
            "alice",
            &ChangedFiles::Fallback(ChangedFallback::Truncated)
        ),
        ChangeFilterMatch::Matched {
            paths_fallback: Some(ChangedFallback::Truncated)
        }
    );
    Ok(())
}
