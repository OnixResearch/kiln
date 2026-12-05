//! ChaosControl-guided adversarial harness (Pass 5) for:
//! 1. `kiln_fleet_core::swarm` (admission against widened/carved claims, watchdog
//!    claim coverage invalidation, monotonic read cursors, verifier separation,
//!    untrusted board safety)
//! 2. `kiln_fleet_core::remediation` (cooldown overflow at `u64::MAX`, budget
//!    exhaustion escalation, prompt UTF-8 byte ceiling, fingerprint invariance)
//! 3. `kiln_fleet_core::units` (basename wildcard slash boundary, manifest
//!    precedence, `check_handoff_files` with widened/carved claims)
//! 4. `kiln_fleet_core::cairn_dag` (cycle detection, completed-root blocking,
//!    trimmed `depends_on` edge resolution)

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::cairn_dag::{
    CairnDagLaunchability, CairnLaunchCandidate, evaluate_cairn_dag_launchability,
};
use kiln_fleet_core::claims::{
    AUTO_CARVE_GRACE_MS, ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, FleetClaimRegistry,
    MAX_WHOLE_REPO_LEASE_MS, MIN_CLAIM_LEASE_MS, decide,
};
use kiln_fleet_core::remediation::{
    FailureSource, MAX_REMEDIATION_PROMPT_BYTES, RemediationAttemptRecord, RemediationDecision,
    RemediationFailureReport, RemediationPolicy, compute_failure_fingerprint, plan_remediation,
};
use kiln_fleet_core::scope::parse_scope;
use kiln_fleet_core::swarm::{
    BoardPostInput, BoardPostKind, MentionTarget, SpawnMemberRequest, SwarmEnvelope, SwarmLedger,
    SwarmMemberState, SwarmRole, SwarmRunConfig, SwarmRunPhase, SubmitVerdictInput,
    VerdictDecision, VerdictOutcome, WatchdogAction, admit_spawn, advance_read_cursor,
    create_swarm_run, evaluate_watchdog, post_to_board, submit_verdict, update_member_state,
};
use kiln_fleet_core::units::{
    CLAIM_UNIT_SCHEMA_VERSION, ClaimUnitManifest, HandoffCheckInput, HandoffScopeDecision,
    PathClaimClass, check_handoff_files, classify_path, glob_matches_path,
};
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

const REPO: &str = "onixresearch/kiln";
const SAMPLE_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn fleet_agent(host: &str, session: &str) -> FleetAgent {
    FleetAgent {
        tool: "antigravity".to_owned(),
        host: host.to_owned(),
        session: session.to_owned(),
    }
}

fn swarm_config(step: usize, max_repair_rounds: u32) -> Option<SwarmRunConfig> {
    let env_scope = parse_scope(REPO, ".").ok()?;
    Some(SwarmRunConfig {
        title: format!("pass5-swarm-{step}"),
        envelope: SwarmEnvelope {
            allowed_scopes: vec![env_scope],
        },
        max_concurrency: 8,
        max_repair_rounds: max_repair_rounds.clamp(1, 4),
        budget_ceiling_units: 1_000,
        stale_after_ms: 60_000,
    })
}

fn exercise_swarm_control_plane(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let now_ms = 1_733_500_000_000u64.saturating_add((step as u64).saturating_mul(1_000));
    let Some(cfg) = swarm_config(step, 1 + u32::try_from(entropy.choose(2)).unwrap_or(0)) else {
        return false;
    };
    let Ok((_, run)) = create_swarm_run(&SwarmLedger::default(), cfg, now_ms) else {
        return false;
    };

    let ctx = ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };

    // Scenario A: External holder acquires crates/a and widens with extra_scopes = [crates/b].
    // Spawning an author on crates/b WITHOUT holding that claim must be refused!
    let external_holder = fleet_agent("aspen2", "ext-holder");
    let Some(scope_a) = parse_scope(REPO, "crates/a").ok() else {
        return false;
    };
    let Some(scope_b) = parse_scope(REPO, "crates/b").ok() else {
        return false;
    };
    let Some(scope_whole) = parse_scope(REPO, ".").ok() else {
        return false;
    };

    let acq_set = ClaimCommand::AcquireSet {
        scopes: vec![scope_a.clone(), scope_b.clone()],
        holder: external_holder,
        purpose: "widened external claim".to_owned(),
        lease_ms: MIN_CLAIM_LEASE_MS.saturating_mul(15),
        attempt: None,
        force_whole: false,
        whole_reason: None,
        pinned: Vec::new(),
        known_units: Vec::new(),
    };
    if let Ok((reg_widened, ClaimOutcome::Granted(_), _)) =
        decide(&FleetClaimRegistry::default(), acq_set, &ctx)
    {
        let target_scope = if entropy.choose(2) == 0 {
            scope_b.clone()
        } else {
            parse_scope(REPO, "crates/b/src").unwrap_or_else(|_| scope_b.clone())
        };
        let req = SpawnMemberRequest {
            name: "author-overlap".to_owned(),
            role: SwarmRole::Author,
            host: "aspen3".to_owned(),
            harness: "omp".to_owned(),
            model: "claude".to_owned(),
            scope: Some(target_scope),
            brief: "attempt spawn on widened extra_scope".to_owned(),
            attempt: None,
            claim_identity: None,
            claim_fence: None,
        };
        let refused_extra_overlap = admit_spawn(&run, None, req, &reg_widened, now_ms).is_err();
        cc_assert_always!(
            refused_extra_overlap,
            "kiln.swarm.admit_respects_extra_scopes_overlap",
            &json!({ "step": step, "refused": refused_extra_overlap })
        );
        oracle.record(
            "kiln.swarm.admit_respects_extra_scopes_overlap",
            PropertyKind::Always,
            refused_extra_overlap,
        );
        hasher.update(&[u8::from(refused_extra_overlap)]);
    }

    // Scenario B: Whole-repo `.` claim on aspen1 has `crates/b` carved out to aspen3.
    // 1) Spawning an author on `crates/b` bound to the carved whole-repo claim MUST be refused.
    // 2) Spawning an author on `crates/b` bound to the carved-out claim on aspen3 MUST succeed.
    // 3) If an author was ALREADY working on `crates/b` bound to the whole-repo claim before
    //    carving, `evaluate_watchdog` MUST escalate once `crates/b` is carved out of that claim.
    let whole_holder = fleet_agent("aspen1", "whole-holder");
    let carver_holder = fleet_agent("aspen3", "carver-holder");
    let acq_whole = ClaimCommand::AcquireSet {
        scopes: vec![scope_whole],
        holder: whole_holder,
        purpose: "whole repo sweep".to_owned(),
        lease_ms: MAX_WHOLE_REPO_LEASE_MS,
        attempt: None,
        force_whole: true,
        whole_reason: Some("mechanical format".to_owned()),
        pinned: Vec::new(),
        known_units: vec!["crates/a".to_owned(), "crates/b".to_owned()],
    };
    if let Ok((reg_whole, ClaimOutcome::Granted(whole_claim), _)) =
        decide(&FleetClaimRegistry::default(), acq_whole, &ctx)
    {
        // Spawn an author bound to `whole_claim` on `crates/b` BEFORE carving.
        let pre_carve_req = SpawnMemberRequest {
            name: "author-whole".to_owned(),
            role: SwarmRole::Author,
            host: "aspen1".to_owned(),
            harness: "omp".to_owned(),
            model: "claude".to_owned(),
            scope: Some(scope_b.clone()),
            brief: "work on crates/b under whole claim".to_owned(),
            attempt: None,
            claim_identity: Some(whole_claim.identity.clone()),
            claim_fence: Some(whole_claim.fence),
        };
        let spawned_before_carve = admit_spawn(&run, None, pre_carve_req, &reg_whole, now_ms).ok();

        // Advance past AUTO_CARVE_GRACE_MS so `carver_holder` carves `crates/b` out of `whole_claim`.
        let carve_ms = now_ms.saturating_add(AUTO_CARVE_GRACE_MS.saturating_add(10));
        let carve_ctx = ClaimContext {
            now_ms: carve_ms,
            attempts: &[],
            foreign: &[],
            coordinator: "britton-desktop",
        };
        let carve_cmd = ClaimCommand::AcquireSet {
            scopes: vec![scope_b.clone()],
            holder: carver_holder,
            purpose: "carve crates/b".to_owned(),
            lease_ms: MIN_CLAIM_LEASE_MS.saturating_mul(10),
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: Vec::new(),
            known_units: Vec::new(),
        };
        if let Ok((reg_carved, ClaimOutcome::Granted(carved_claim), _)) =
            decide(&reg_whole, carve_cmd, &carve_ctx)
        {
            // B1: Even after the carver releases its claim, the parent whole-repo claim STILL
            // has `crates/b` in `carved_units`, so binding an author to it MUST fail!
            if let Ok((reg_post_release, _, _)) = decide(
                &reg_carved,
                ClaimCommand::Release {
                    identity: carved_claim.identity.clone(),
                    fence: carved_claim.fence,
                    note: "carver finished".to_owned(),
                },
                &carve_ctx,
            ) {
                let stale_bind_req = SpawnMemberRequest {
                    name: "author-stale-whole".to_owned(),
                    role: SwarmRole::Author,
                    host: "aspen1".to_owned(),
                    harness: "omp".to_owned(),
                    model: "claude".to_owned(),
                    scope: Some(scope_b.clone()),
                    brief: "try binding carved unit to whole claim".to_owned(),
                    attempt: None,
                    claim_identity: Some(whole_claim.identity.clone()),
                    claim_fence: Some(whole_claim.fence),
                };
                let carved_bind_refused =
                    admit_spawn(&run, None, stale_bind_req, &reg_post_release, carve_ms).is_err();
                cc_assert_always!(
                    carved_bind_refused,
                    "kiln.swarm.admit_respects_carved_claim_binding",
                    &json!({ "step": step, "refused": carved_bind_refused })
                );
                oracle.record(
                    "kiln.swarm.admit_respects_carved_claim_binding",
                    PropertyKind::Always,
                    carved_bind_refused,
                );
                hasher.update(&[u8::from(carved_bind_refused)]);
            }

            // B2: The new holder of the carved unit MUST be allowed to spawn on `crates/b`.
            let new_holder_req = SpawnMemberRequest {
                name: "author-carver".to_owned(),
                role: SwarmRole::Author,
                host: "aspen3".to_owned(),
                harness: "omp".to_owned(),
                model: "claude".to_owned(),
                scope: Some(scope_b.clone()),
                brief: "work on freshly carved crates/b".to_owned(),
                attempt: None,
                claim_identity: Some(carved_claim.identity.clone()),
                claim_fence: Some(carved_claim.fence),
            };
            let carved_holder_admitted =
                admit_spawn(&run, None, new_holder_req, &reg_carved, carve_ms).is_ok();
            cc_assert_always!(
                carved_holder_admitted,
                "kiln.swarm.admit_allows_carved_unit_for_other_claim",
                &json!({ "step": step, "admitted": carved_holder_admitted })
            );
            oracle.record(
                "kiln.swarm.admit_allows_carved_unit_for_other_claim",
                PropertyKind::Always,
                carved_holder_admitted,
            );

            // B3: Watchdog MUST flag the previously-spawned `author-whole` whose bound claim
            // lost coverage of `crates/b` via carving (even when observation is fresh!).
            if let Some((mut run_with_author, _, _)) = spawned_before_carve {
                if let Some(m) = run_with_author.members.get_mut("author-whole") {
                    m.observed_ms = carve_ms;
                }
                let actions = evaluate_watchdog(&run_with_author, &reg_carved, carve_ms);
                let flagged = actions.iter().any(|action| {
                    matches!(
                        action,
                        WatchdogAction::StaleObservationEscalation { member, .. }
                            if member == "author-whole"
                    )
                });
                cc_assert_always!(
                    flagged,
                    "kiln.swarm.watchdog_flags_carved_or_narrowed_member_claim",
                    &json!({ "step": step, "flagged": flagged, "actions": actions.len() })
                );
                oracle.record(
                    "kiln.swarm.watchdog_flags_carved_or_narrowed_member_claim",
                    PropertyKind::Always,
                    flagged,
                );
            }
            hasher.update(&[u8::from(carved_holder_admitted)]);
        }
    }

    // Scenario C: Monotonic read cursor across `advance_read_cursor` -> `PausedQuota`
    // + verifier separation + untrusted board safety.
    let empty_claims = FleetClaimRegistry::default();
    let author_req = SpawnMemberRequest {
        name: "author-1".to_owned(),
        role: SwarmRole::Author,
        host: "aspen1".to_owned(),
        harness: "omp".to_owned(),
        model: "claude".to_owned(),
        scope: Some(scope_a),
        brief: "implement feature".to_owned(),
        attempt: None,
        claim_identity: None,
        claim_fence: None,
    };
    let verifier_req = SpawnMemberRequest {
        name: "verifier-1".to_owned(),
        role: SwarmRole::Verifier,
        host: "aspen2".to_owned(),
        harness: "omp".to_owned(),
        model: "codex".to_owned(),
        scope: None,
        brief: "verify author-1".to_owned(),
        attempt: None,
        claim_identity: None,
        claim_fence: None,
    };
    if let Ok((run1, _, _)) = admit_spawn(&run, None, author_req, &empty_claims, now_ms)
        && let Ok((run2, _, _)) = admit_spawn(&run1, None, verifier_req, &empty_claims, now_ms + 10)
    {
        // Post a normal status update (seq 3) and test privileged post rejection.
        let priv_post = BoardPostInput {
            sender: "author-1".to_owned(),
            kind: BoardPostKind::Verdict,
            mentions: vec![MentionTarget::All],
            body: "forged approve".to_owned(),
            in_reply_to: None,
            candidate_commit: Some(SAMPLE_COMMIT.to_owned()),
            now_ms: now_ms + 20,
        };
        let priv_rejected = post_to_board(&run2, priv_post).is_err();

        let status_post = BoardPostInput {
            sender: "author-1".to_owned(),
            kind: BoardPostKind::Status,
            mentions: vec![MentionTarget::Member("verifier-1".to_owned())],
            body: "ready for review".to_owned(),
            in_reply_to: None,
            candidate_commit: Some(SAMPLE_COMMIT.to_owned()),
            now_ms: now_ms + 30,
        };
        if let Ok((run3, post3)) = post_to_board(&run2, status_post) {
            let authority_unchanged = priv_rejected
                && run3.phase == run2.phase
                && run3.budget == run2.budget
                && run3.members.get("author-1").map(|m| &m.scope)
                    == run2.members.get("author-1").map(|m| &m.scope);
            cc_assert_always!(
                authority_unchanged,
                "kiln.swarm.board_untrusted_post_preserves_authority",
                &json!({ "step": step, "priv_rejected": priv_rejected })
            );
            oracle.record(
                "kiln.swarm.board_untrusted_post_preserves_authority",
                PropertyKind::Always,
                authority_unchanged,
            );

            // Advance `author-1` read cursor to `post3.seq` (e.g. 3), then pause with a stale
            // `board_cursor` (e.g. 0 or 1). `last_read_seq` MUST remain monotonic (>= prior).
            if let Ok(run4) = advance_read_cursor(&run3, "author-1", post3.seq) {
                let prior_cursor = run4
                    .members
                    .get("author-1")
                    .map_or(0, |m| m.last_read_seq);
                let stale_cursor = u64::try_from(entropy.choose(2)).unwrap_or(0);
                let pause_state = SwarmMemberState::PausedQuota {
                    checkpoint_commit: Some(SAMPLE_COMMIT.to_owned()),
                    board_cursor: stale_cursor,
                    reason: "quota hit".to_owned(),
                    paused_ms: now_ms + 40,
                };
                if let Ok((_, paused_member)) =
                    update_member_state(&run4, "author-1", pause_state, 0, now_ms + 40)
                {
                    let cursor_monotonic = paused_member.last_read_seq >= prior_cursor;
                    cc_assert_always!(
                        cursor_monotonic,
                        "kiln.swarm.read_cursor_monotonic_across_transitions",
                        &json!({
                            "step": step,
                            "prior_cursor": prior_cursor,
                            "after_cursor": paused_member.last_read_seq
                        })
                    );
                    oracle.record(
                        "kiln.swarm.read_cursor_monotonic_across_transitions",
                        PropertyKind::Always,
                        cursor_monotonic,
                    );
                }
            }

            // Verifier submits RequestChanges beyond max_repair_rounds -> must Escalate.
            let mut cur_run = run3;
            let max_rounds = cur_run.config.max_repair_rounds;
            let mut escalation_ok = true;
            for r in 0..=max_rounds {
                let v_in = SubmitVerdictInput {
                    verifier: "verifier-1".to_owned(),
                    author: "author-1".to_owned(),
                    commit: SAMPLE_COMMIT.to_owned(),
                    decision: VerdictDecision::RequestChanges {
                        findings: vec![format!("finding-{r}")],
                    },
                    now_ms: now_ms + 50 + u64::from(r),
                };
                match submit_verdict(&cur_run, v_in) {
                    Ok((next_run, _, outcome, _)) => {
                        if r < max_rounds {
                            escalation_ok &= matches!(outcome, VerdictOutcome::WakeAuthor { .. })
                                && next_run.phase == SwarmRunPhase::Active;
                        } else {
                            escalation_ok &= matches!(outcome, VerdictOutcome::Escalated { .. })
                                && next_run.phase == SwarmRunPhase::Escalated;
                        }
                        cur_run = next_run;
                    }
                    Err(_) => {
                        escalation_ok = false;
                        break;
                    }
                }
            }
            cc_assert_always!(
                escalation_ok,
                "kiln.swarm.verdict_repair_rounds_escalate_exactly",
                &json!({ "step": step, "max_rounds": max_rounds, "ok": escalation_ok })
            );
            oracle.record(
                "kiln.swarm.verdict_repair_rounds_escalate_exactly",
                PropertyKind::Always,
                escalation_ok,
            );
            return true;
        }
    }
    false
}

fn exercise_remediation(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    let source = match entropy.choose(4) {
        0 => FailureSource::NixEval,
        1 => FailureSource::NixBuild {
            attr_path: "packages.x86_64-linux.kiln".to_owned(),
            drv_path: Some("/nix/store/aaaa-kiln.drv".to_owned()),
        },
        2 => FailureSource::DeployGuardDegraded {
            host: "aspen3".to_owned(),
            failed_check: "healthz".to_owned(),
        },
        _ => FailureSource::CheckGate {
            gate_name: "clippy".to_owned(),
        },
    };
    let multibyte_tail = "🔥".repeat(600); // 2,400 bytes > MAX_REMEDIATION_PROMPT_BYTES (2,048)
    let report = RemediationFailureReport {
        repository: REPO.to_owned(),
        branch: "main".to_owned(),
        revision: SAMPLE_COMMIT.to_owned(),
        candidate_id: format!("cand-{step}"),
        source,
        error_summary: "  error[E0308]:\tmismatched   types\n ".to_owned(),
        log_tail: multibyte_tail,
        eval_warnings: vec!["warning: unused var".to_owned()],
        reported_ms: 1_000,
    };
    let mut alt_report = report.clone();
    alt_report.error_summary = "error[E0308]: mismatched types".to_owned();

    let Ok(fp1) = compute_failure_fingerprint(&report) else {
        return false;
    };
    let Ok(fp2) = compute_failure_fingerprint(&alt_report) else {
        return false;
    };
    let fp_invariant = fp1 == fp2 && fp1.len() == 64;
    cc_assert_always!(
        fp_invariant,
        "kiln.remediation.fingerprint_whitespace_invariant",
        &json!({ "step": step, "equal": fp1 == fp2 })
    );
    oracle.record(
        "kiln.remediation.fingerprint_whitespace_invariant",
        PropertyKind::Always,
        fp_invariant,
    );

    let policy = RemediationPolicy {
        enabled: true,
        max_attempts_per_fingerprint: 3,
        cooldown_ms: 10_000u64.saturating_add((entropy.next_u64() % 60_000) + 1),
        auto_remediate_branches: vec!["main".to_owned(), "release/*".to_owned()],
        escalate_on_deploy_degraded: false,
    };

    // 1) Cooldown near `u64::MAX` must NOT be bypassed by saturating_add overflow!
    let near_max = entropy.choose(2) == 0;
    let last_started_ms = if near_max {
        u64::MAX.saturating_sub(entropy.next_u64() % 500)
    } else {
        1_000_000u64
    };
    let now_ms = if near_max {
        u64::MAX
    } else {
        last_started_ms.saturating_add(policy.cooldown_ms / 2)
    };
    let history = vec![RemediationAttemptRecord {
        fingerprint: fp1.clone(),
        candidate_id: "prior-cand".to_owned(),
        attempt_number: 1,
        started_ms: last_started_ms,
        active: false,
    }];
    let expected_cooldown =
        u128::from(now_ms) < u128::from(last_started_ms) + u128::from(policy.cooldown_ms);
    if let Ok(decision) = plan_remediation(&policy, &report, &history, now_ms) {
        let cooldown_ok = !expected_cooldown
            || matches!(
                decision,
                RemediationDecision::DeferCooldown {
                    retry_after_ms,
                    ..
                } if retry_after_ms > 0
            );
        cc_assert_always!(
            cooldown_ok,
            "kiln.remediation.cooldown_not_bypassed_at_u64_max",
            &json!({
                "step": step,
                "near_max": near_max,
                "last_started_ms": last_started_ms,
                "now_ms": now_ms,
                "cooldown_ms": policy.cooldown_ms,
                "decision": decision
            })
        );
        oracle.record(
            "kiln.remediation.cooldown_not_bypassed_at_u64_max",
            PropertyKind::Always,
            cooldown_ok,
        );
    }

    // 2) Enqueue emits bounded UTF-8 prompt <= MAX_REMEDIATION_PROMPT_BYTES.
    if let Ok(RemediationDecision::EnqueueRepairWork(plan)) =
        plan_remediation(&policy, &report, &[], 50_000)
    {
        let bounded = plan.prompt_summary.len() <= MAX_REMEDIATION_PROMPT_BYTES;
        cc_assert_always!(
            bounded,
            "kiln.remediation.prompt_always_within_max_bytes",
            &json!({ "step": step, "len": plan.prompt_summary.len() })
        );
        oracle.record(
            "kiln.remediation.prompt_always_within_max_bytes",
            PropertyKind::Always,
            bounded,
        );
        hasher.update(plan.fingerprint.as_bytes());
    }

    // 3) Exhausted budget always escalates.
    let exhausted_history: Vec<RemediationAttemptRecord> = (1..=3)
        .map(|n| RemediationAttemptRecord {
            fingerprint: fp1.clone(),
            candidate_id: format!("c-{n}"),
            attempt_number: n,
            started_ms: u64::from(n) * 1_000,
            active: false,
        })
        .collect();
    if let Ok(decision) = plan_remediation(&policy, &report, &exhausted_history, 1_000_000) {
        let escalated = matches!(decision, RemediationDecision::EscalateOperator { .. });
        cc_assert_always!(
            escalated,
            "kiln.remediation.budget_exhausted_always_escalates",
            &json!({ "step": step, "escalated": escalated })
        );
        oracle.record(
            "kiln.remediation.budget_exhausted_always_escalates",
            PropertyKind::Always,
            escalated,
        );
    }

    true
}

fn exercise_units_and_handoff(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    // 1) Basename wildcard without `/` MUST only match the basename segment, never across `/`.
    let cases = [
        ("a*b", "a/mid/b", false),
        ("foo?bar", "foo/bar", false),
        ("crates*rs", "crates/kiln/lib.rs", false),
        ("*.generated.toml", "crates/a/foo.generated.toml", true),
        ("a*b", "dir/a_mid_b", true),
    ];
    let idx = entropy.choose(cases.len());
    if let Some(&(pat, path, expected)) = cases.get(idx) {
        let actual = glob_matches_path(pat, path);
        let ok = actual == expected;
        cc_assert_always!(
            ok,
            "kiln.units.basename_wildcard_never_crosses_slash",
            &json!({ "step": step, "pat": pat, "path": path, "expected": expected, "actual": actual })
        );
        oracle.record(
            "kiln.units.basename_wildcard_never_crosses_slash",
            PropertyKind::Always,
            ok,
        );
        hasher.update(&[u8::from(ok)]);
    }

    // 2) Manifest precedence: generated > shared_append > units.
    let manifest = ClaimUnitManifest {
        schema_version: CLAIM_UNIT_SCHEMA_VERSION,
        units: vec!["crates/*".to_owned(), "docs".to_owned()],
        generated: vec!["*.generated.toml".to_owned()],
        shared_append: vec!["crates/*/src/lib.rs".to_owned()],
    };
    let prec_ok = classify_path(Some(&manifest), "crates/a/foo.generated.toml")
        == PathClaimClass::Generated
        && classify_path(Some(&manifest), "crates/a/src/lib.rs") == PathClaimClass::SharedAppend
        && classify_path(Some(&manifest), "crates/a/src/core.rs")
            == PathClaimClass::ExclusiveUnit("crates/a".to_owned());
    cc_assert_always!(
        prec_ok,
        "kiln.units.precedence_generated_over_shared_over_unit",
        &json!({ "step": step, "ok": prec_ok })
    );
    oracle.record(
        "kiln.units.precedence_generated_over_shared_over_unit",
        PropertyKind::Always,
        prec_ok,
    );

    // 3) `check_handoff_files` respects widened `extra_scopes` and carved units.
    let now_ms = 1_733_600_000_000u64;
    let ctx = ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let holder_a = fleet_agent("aspen1", "h-a");
    let holder_b = fleet_agent("aspen2", "h-b");
    if let (Ok(scope_a), Ok(scope_b)) = (
        parse_scope(REPO, "crates/a"),
        parse_scope(REPO, "crates/b"),
    ) {
        let cmd = ClaimCommand::AcquireSet {
            scopes: vec![scope_a, scope_b],
            holder: holder_a.clone(),
            purpose: "multi-unit".to_owned(),
            lease_ms: MIN_CLAIM_LEASE_MS.saturating_mul(10),
            attempt: None,
            force_whole: false,
            whole_reason: None,
            pinned: Vec::new(),
            known_units: Vec::new(),
        };
        if let Ok((reg, _, _)) = decide(&FleetClaimRegistry::default(), cmd, &ctx) {
            let own_ok = check_handoff_files(
                &reg,
                &holder_a,
                &HandoffCheckInput {
                    manifest: Some(&manifest),
                    repo: REPO,
                    files: &["crates/b/src/extra.rs"],
                    now_ms,
                },
            )
            .is_ok_and(|d| d == HandoffScopeDecision::Covered);

            let other_blocked = check_handoff_files(
                &reg,
                &holder_b,
                &HandoffCheckInput {
                    manifest: Some(&manifest),
                    repo: REPO,
                    files: &["crates/b/src/extra.rs"],
                    now_ms,
                },
            )
            .is_ok_and(|d| matches!(d, HandoffScopeDecision::EnqueueAfter { .. }));

            let ok = own_ok && other_blocked;
            cc_assert_always!(
                ok,
                "kiln.units.handoff_respects_widened_claims",
                &json!({ "step": step, "own_ok": own_ok, "other_blocked": other_blocked })
            );
            oracle.record(
                "kiln.units.handoff_respects_widened_claims",
                PropertyKind::Always,
                ok,
            );
        }
    }
    true
}

fn exercise_cairn_dag(
    entropy: &mut dyn ChaosEntropy,
    step: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) -> bool {
    // 1) Whitespace-padded `depends_on` edges must be trimmed and respected for cycles and
    //    incomplete ancestor counts (never silently dropped!).
    let pad = if entropy.choose(2) == 0 {
        " dep-a ".to_owned()
    } else {
        "\tdep-a\n".to_owned()
    };
    let deps_root = vec![pad];
    let deps_a_cycle = vec![" root-c ".to_owned()];
    let deps_empty: Vec<String> = Vec::new();

    // Case 1a: Cycle through whitespace-padded depends_on MUST return DependencyCycle.
    let cyclic_candidates = [
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "root-c",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps_root,
        },
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "dep-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps_a_cycle,
        },
    ];
    let cyc_verdict = evaluate_cairn_dag_launchability(&cyclic_candidates, REPO, Some("root-c"));
    let cyc_ok = cyc_verdict == CairnDagLaunchability::DependencyCycle
        && !cyc_verdict.is_launchable();
    cc_assert_always!(
        cyc_ok,
        "kiln.cairn_dag.trimmed_depends_on_cycle_detected",
        &json!({ "step": step, "verdict": format!("{cyc_verdict:?}") })
    );
    oracle.record(
        "kiln.cairn_dag.trimmed_depends_on_cycle_detected",
        PropertyKind::Always,
        cyc_ok,
    );

    // Case 1b: Acyclic whitespace-padded depends_on MUST count incomplete ancestors accurately.
    let acyclic_candidates = [
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "root-c",
            archived: false,
            task_done: 1,
            task_total: 3,
            depends_on: &deps_root,
        },
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "dep-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps_empty,
        },
    ];
    let acyc_verdict =
        evaluate_cairn_dag_launchability(&acyclic_candidates, REPO, Some(" root-c "));
    let acyc_ok = matches!(
        acyc_verdict,
        CairnDagLaunchability::Launchable {
            launchable_nodes: 2,
            total_active_nodes: 2,
            incomplete_ancestors: 1
        }
    );
    cc_assert_always!(
        acyc_ok,
        "kiln.cairn_dag.trimmed_depends_on_ancestors_counted",
        &json!({ "step": step, "verdict": format!("{acyc_verdict:?}") })
    );
    oracle.record(
        "kiln.cairn_dag.trimmed_depends_on_ancestors_counted",
        PropertyKind::Always,
        acyc_ok,
    );

    // Case 2: Completed root is never launchable even when an ancestor is incomplete.
    let completed_root_candidates = [
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "root-done",
            archived: false,
            task_done: 4,
            task_total: 4,
            depends_on: &deps_root,
        },
        CairnLaunchCandidate {
            repository: REPO,
            change_id: "dep-a",
            archived: false,
            task_done: 0,
            task_total: 2,
            depends_on: &deps_empty,
        },
    ];
    let done_verdict =
        evaluate_cairn_dag_launchability(&completed_root_candidates, REPO, Some("root-done"));
    let done_ok = !done_verdict.is_launchable()
        && matches!(
            done_verdict,
            CairnDagLaunchability::RootAlreadyCompleted {
                incomplete_ancestors: 1
            }
        );
    cc_assert_always!(
        done_ok,
        "kiln.cairn_dag.completed_root_never_launchable",
        &json!({ "step": step, "verdict": format!("{done_verdict:?}") })
    );
    oracle.record(
        "kiln.cairn_dag.completed_root_never_launchable",
        PropertyKind::Always,
        done_ok,
    );

    hasher.update(&[u8::from(cyc_ok), u8::from(acyc_ok), u8::from(done_ok)]);
    true
}

/// Run the Pass 5 adversarial ChaosControl harness across Swarm control plane,
/// Self-Healing Remediation, Claim Units/Glob matcher, and Cairn DAG launchability.
pub fn run_swarm_remediation_units_dag_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let mut saw_swarm = false;
    let mut saw_remediation = false;
    let mut saw_units = false;
    let mut saw_dag = false;

    for step in 0..steps {
        match entropy.choose(4) {
            0 => saw_swarm |= exercise_swarm_control_plane(entropy, step, oracle, &mut hasher),
            1 => saw_remediation |= exercise_remediation(entropy, step, oracle, &mut hasher),
            2 => saw_units |= exercise_units_and_handoff(entropy, step, oracle, &mut hasher),
            _ => saw_dag |= exercise_cairn_dag(entropy, step, oracle, &mut hasher),
        }
    }

    let all_exercised = saw_swarm && saw_remediation && saw_units && saw_dag;
    cc_assert_sometimes!(
        all_exercised,
        "kiln.pass5.all_four_domains_exercised",
        &json!({
            "swarm": saw_swarm,
            "remediation": saw_remediation,
            "units": saw_units,
            "dag": saw_dag
        })
    );
    oracle.record(
        "kiln.pass5.all_four_domains_exercised",
        PropertyKind::Sometimes,
        all_exercised,
    );

    cc_assert_reachable!(
        "kiln.pass5.swarm_remediation_units_dag_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.pass5.swarm_remediation_units_dag_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
