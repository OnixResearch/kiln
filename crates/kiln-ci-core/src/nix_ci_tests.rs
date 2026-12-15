use super::*;
use alloc::vec;

fn sample_effect(name: &str, attr_path: &str) -> EffectSpec {
    EffectSpec {
        name: name.to_string(),
        attr_path: attr_path.to_string(),
        triggers: vec![EffectTrigger::OnPush],
        depends_on: Vec::new(),
        lock_name: None,
        timeout_secs: DEFAULT_EFFECT_TIMEOUT_SECS,
        skip_if_unchanged: true,
        on_failure: EffectFailureAction::FailOnly,
    }
}

fn sample_policy() -> CiRepoPolicy {
    CiRepoPolicy {
        schema_version: CI_POLICY_SCHEMA_VERSION,
        repository: "OnixResearch/kiln".to_string(),
        default_branch: "main".to_string(),
        attribute: "checks.x86_64-linux.default".to_string(),
        flake_dir: ".".to_string(),
        lock_file: "flake.lock".to_string(),
        build_branches: vec!["main".to_string(), "release/*".to_string()],
        effects_branches: vec!["main".to_string()],
        effects_on_pull_requests: false,
        trusted_associations: vec!["OWNER".to_string(), "MEMBER".to_string()],
        id_token_audiences: vec!["kiln://effects/OnixResearch/kiln".to_string()],
        effects: vec![sample_effect("cache-warm", "packages.x86_64-linux.default")],
    }
}

#[test]
fn validate_ci_policy_accepts_valid_policy_and_roundtrips_json() {
    let policy = sample_policy();
    assert_eq!(validate_ci_policy(&policy), Ok(()));

    let serialized = serde_json::to_string(&policy);
    assert!(serialized.is_ok());
    if let Ok(json) = serialized {
        let decoded: Result<CiRepoPolicy, _> = serde_json::from_str(&json);
        assert_eq!(decoded.ok(), Some(policy));
    }
}

#[test]
fn validate_ci_policy_rejects_bad_schema_repo_and_bounds() {
    let mut bad_version = sample_policy();
    bad_version.schema_version = 99;
    assert_eq!(
        validate_ci_policy(&bad_version).err().map(|d| d.code),
        Some("ci_policy_schema_version".to_string())
    );

    for bad_repo in [
        "kiln",
        "OnixResearch/",
        "/kiln",
        "a/b/c",
        "../kiln",
        "a b/c",
    ] {
        let mut policy = sample_policy();
        policy.repository = bad_repo.to_string();
        assert_eq!(
            validate_ci_policy(&policy).err().map(|d| d.code),
            Some("ci_policy_repository".to_string()),
            "expected invalid repository for {bad_repo}"
        );
    }

    let mut bad_branch = sample_policy();
    bad_branch.default_branch = " ".to_string();
    assert_eq!(
        validate_ci_policy(&bad_branch).err().map(|d| d.code),
        Some("ci_policy_default_branch".to_string())
    );

    let mut oversized_attr = sample_policy();
    oversized_attr.attribute = "a".repeat(MAX_ATTR_PATH_BYTES + 1);
    assert_eq!(
        validate_ci_policy(&oversized_attr).err().map(|d| d.code),
        Some("ci_policy_attribute".to_string())
    );

    let mut too_many_effects = sample_policy();
    too_many_effects.effects = (0..=MAX_EFFECTS_PER_REPO)
        .map(|idx| sample_effect(&format!("eff-{idx}"), "packages.x86_64-linux.default"))
        .collect();
    assert_eq!(
        validate_ci_policy(&too_many_effects).err().map(|d| d.code),
        Some("ci_policy_effects_bound".to_string())
    );

    let mut too_many_patterns = sample_policy();
    too_many_patterns.build_branches = (0..=MAX_BRANCH_PATTERNS)
        .map(|idx| format!("branch-{idx}"))
        .collect();
    assert_eq!(
        validate_ci_policy(&too_many_patterns).err().map(|d| d.code),
        Some("ci_policy_branch_patterns_bound".to_string())
    );
}

#[test]
fn validate_ci_policy_rejects_path_traversal_in_flake_dir_and_lock_file() {
    for good_dir in [".", "nix", "nix/ci"] {
        let mut policy = sample_policy();
        policy.flake_dir = good_dir.to_string();
        assert_eq!(validate_ci_policy(&policy), Ok(()), "{good_dir}");
    }

    for bad_dir in [
        "",
        "/etc",
        "../flake",
        "nix/../secrets",
        "nix\\ci",
        "nix//ci",
    ] {
        let mut policy = sample_policy();
        policy.flake_dir = bad_dir.to_string();
        assert_eq!(
            validate_ci_policy(&policy).err().map(|d| d.code),
            Some("ci_policy_flake_dir".to_string()),
            "expected rejection for flake_dir={bad_dir}"
        );
    }

    for good_lock in ["flake.lock", "nix/flake.lock"] {
        let mut policy = sample_policy();
        policy.lock_file = good_lock.to_string();
        assert_eq!(validate_ci_policy(&policy), Ok(()), "{good_lock}");
    }

    for bad_lock in [
        "",
        ".",
        "/etc/passwd",
        "../flake.lock",
        "nix/../flake.lock",
        "nix\\flake.lock",
    ] {
        let mut policy = sample_policy();
        policy.lock_file = bad_lock.to_string();
        assert_eq!(
            validate_ci_policy(&policy).err().map(|d| d.code),
            Some("ci_policy_lock_file".to_string()),
            "expected rejection for lock_file={bad_lock}"
        );
    }
}

#[test]
fn validate_ci_policy_rejects_cycles_unknown_deps_duplicates_and_bad_timeouts() {
    let mut cycle = sample_policy();
    let mut a = sample_effect("alpha", "checks.x86_64-linux.a");
    a.depends_on = vec!["beta".to_string()];
    let mut b = sample_effect("beta", "checks.x86_64-linux.b");
    b.depends_on = vec!["alpha".to_string()];
    cycle.effects = vec![a, b];
    assert_eq!(
        validate_ci_policy(&cycle).err().map(|d| d.code),
        Some("ci_policy_effect_cycle".to_string())
    );

    let mut self_cycle = sample_policy();
    let mut s = sample_effect("self-loop", "checks.x86_64-linux.s");
    s.depends_on = vec!["self-loop".to_string()];
    self_cycle.effects = vec![s];
    assert_eq!(
        validate_ci_policy(&self_cycle).err().map(|d| d.code),
        Some("ci_policy_effect_cycle".to_string())
    );

    let mut unknown_dep = sample_policy();
    let mut u = sample_effect("deploy", "packages.x86_64-linux.deploy");
    u.depends_on = vec!["nonexistent".to_string()];
    unknown_dep.effects = vec![u];
    assert_eq!(
        validate_ci_policy(&unknown_dep).err().map(|d| d.code),
        Some("ci_policy_unknown_dependency".to_string())
    );

    let mut duplicate = sample_policy();
    duplicate.effects = vec![
        sample_effect("dup", "packages.x86_64-linux.a"),
        sample_effect("dup", "packages.x86_64-linux.b"),
    ];
    assert_eq!(
        validate_ci_policy(&duplicate).err().map(|d| d.code),
        Some("ci_policy_duplicate_effect".to_string())
    );

    let mut low_timeout = sample_policy();
    let mut low_effect = sample_effect("low-timeout", "packages.x86_64-linux.a");
    low_effect.timeout_secs = MIN_EFFECT_TIMEOUT_SECS - 1;
    low_timeout.effects = vec![low_effect];
    assert_eq!(
        validate_ci_policy(&low_timeout).err().map(|d| d.code),
        Some("ci_policy_effect_timeout".to_string())
    );

    let mut high_timeout = sample_policy();
    let mut high_effect = sample_effect("high-timeout", "packages.x86_64-linux.a");
    high_effect.timeout_secs = MAX_EFFECT_TIMEOUT_SECS + 1;
    high_timeout.effects = vec![high_effect];
    assert_eq!(
        validate_ci_policy(&high_timeout).err().map(|d| d.code),
        Some("ci_policy_effect_timeout".to_string())
    );

    let mut bad_lock = sample_policy();
    let mut bad_lock_effect = sample_effect("bad-lock", "packages.x86_64-linux.a");
    bad_lock_effect.lock_name = Some("../bad lock".to_string());
    bad_lock.effects = vec![bad_lock_effect];
    assert_eq!(
        validate_ci_policy(&bad_lock).err().map(|d| d.code),
        Some("ci_policy_effect_lock_name".to_string())
    );
}

#[test]
fn branch_matches_patterns_supports_globs_and_head_refs() {
    let patterns = vec![
        "main".to_string(),
        "release/*".to_string(),
        "feature/**".to_string(),
    ];
    assert!(branch_matches_patterns("main", &patterns));
    assert!(branch_matches_patterns("refs/heads/main", &patterns));
    assert!(branch_matches_patterns("release/v1.0", &patterns));
    assert!(!branch_matches_patterns("release/v1/hotfix", &patterns));
    assert!(branch_matches_patterns("feature/a/b", &patterns));
    assert!(!branch_matches_patterns("develop", &patterns));
    assert!(!branch_matches_patterns("", &patterns));
    assert!(!branch_matches_patterns("main", &[]));
}

#[test]
fn plan_effects_dag_orders_deterministically_and_maps_lock_scope() {
    let mut policy = sample_policy();
    let build_base = sample_effect("zeta-root", "packages.x86_64-linux.root");
    let mut branch_b = sample_effect("beta-mid", "packages.x86_64-linux.mid-b");
    branch_b.depends_on = vec!["zeta-root".to_string()];
    let mut branch_a = sample_effect("alpha-mid", "packages.x86_64-linux.mid-a");
    branch_a.depends_on = vec!["zeta-root".to_string()];
    let mut final_step = sample_effect("omega-deploy", "packages.x86_64-linux.deploy");
    final_step.depends_on = vec!["beta-mid".to_string(), "alpha-mid".to_string()];
    final_step.lock_name = Some("deploy-prod".to_string());
    final_step.on_failure = EffectFailureAction::Escalate;

    policy.effects = vec![final_step, branch_b, branch_a, build_base];

    let ctx = EffectTriggerContext {
        branch: "main".to_string(),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: None,
    };
    let observed = BTreeMap::from([
        (
            "packages.x86_64-linux.root".to_string(),
            "drv-root".to_string(),
        ),
        (
            "packages.x86_64-linux.mid-a".to_string(),
            "drv-a".to_string(),
        ),
        (
            "packages.x86_64-linux.mid-b".to_string(),
            "drv-b".to_string(),
        ),
        (
            "packages.x86_64-linux.deploy".to_string(),
            "drv-deploy".to_string(),
        ),
    ]);
    let last_succeeded = BTreeMap::new();

    let result = plan_effects_dag(&policy, &ctx, &observed, &last_succeeded);
    assert_eq!(
        result,
        Ok(vec![
            EffectStepDisposition::Run {
                name: "zeta-root".to_string(),
                attr_path: "packages.x86_64-linux.root".to_string(),
                lock_scope: None,
                drv_hash: "drv-root".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
            EffectStepDisposition::Run {
                name: "alpha-mid".to_string(),
                attr_path: "packages.x86_64-linux.mid-a".to_string(),
                lock_scope: None,
                drv_hash: "drv-a".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
            EffectStepDisposition::Run {
                name: "beta-mid".to_string(),
                attr_path: "packages.x86_64-linux.mid-b".to_string(),
                lock_scope: None,
                drv_hash: "drv-b".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
            EffectStepDisposition::Run {
                name: "omega-deploy".to_string(),
                attr_path: "packages.x86_64-linux.deploy".to_string(),
                lock_scope: Some("OnixResearch/kiln effect/deploy-prod".to_string()),
                drv_hash: "drv-deploy".to_string(),
                on_failure: EffectFailureAction::Escalate,
            },
        ])
    );
}

#[test]
fn plan_effects_dag_skips_unchanged_and_enforces_pr_branch_and_triggers() {
    let mut policy = sample_policy();
    let mut e1 = sample_effect("a-skip", "packages.x86_64-linux.a");
    e1.skip_if_unchanged = true;
    let mut e2 = sample_effect("b-always", "packages.x86_64-linux.b");
    e2.skip_if_unchanged = false;
    let mut e3 = sample_effect("c-pr-and-cron", "packages.x86_64-linux.c");
    e3.triggers = vec![
        EffectTrigger::OnPullRequest,
        EffectTrigger::Scheduled {
            cron: "0 * * * *".to_string(),
        },
    ];
    policy.effects = vec![e1, e2, e3];

    let observed = BTreeMap::from([
        ("packages.x86_64-linux.a".to_string(), "drv-a-1".to_string()),
        ("packages.x86_64-linux.b".to_string(), "drv-b-1".to_string()),
        ("packages.x86_64-linux.c".to_string(), "drv-c-1".to_string()),
    ]);
    let last_succeeded = BTreeMap::from([
        ("a-skip".to_string(), "drv-a-1".to_string()),
        ("b-always".to_string(), "drv-b-1".to_string()),
    ]);

    let push_ctx = EffectTriggerContext {
        branch: "main".to_string(),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: None,
    };
    assert_eq!(
        plan_effects_dag(&policy, &push_ctx, &observed, &last_succeeded),
        Ok(vec![
            EffectStepDisposition::SkipUnchanged {
                name: "a-skip".to_string(),
                drv_hash: "drv-a-1".to_string(),
            },
            EffectStepDisposition::Run {
                name: "b-always".to_string(),
                attr_path: "packages.x86_64-linux.b".to_string(),
                lock_scope: None,
                drv_hash: "drv-b-1".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
            EffectStepDisposition::SkipTriggerMismatch {
                name: "c-pr-and-cron".to_string(),
            },
        ])
    );

    // PR effects are denied by default (`effects_on_pull_requests = false`).
    let pr_ctx = EffectTriggerContext {
        branch: "main".to_string(),
        is_pull_request: true,
        is_tag: false,
        scheduled_cron: None,
    };
    assert_eq!(
        plan_effects_dag(&policy, &pr_ctx, &observed, &last_succeeded),
        Ok(vec![
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "a-skip".to_string(),
            },
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "b-always".to_string(),
            },
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "c-pr-and-cron".to_string(),
            },
        ])
    );

    // Enabling PR effects permits matching OnPullRequest triggers only.
    policy.effects_on_pull_requests = true;
    assert_eq!(
        plan_effects_dag(&policy, &pr_ctx, &observed, &last_succeeded),
        Ok(vec![
            EffectStepDisposition::SkipTriggerMismatch {
                name: "a-skip".to_string(),
            },
            EffectStepDisposition::SkipTriggerMismatch {
                name: "b-always".to_string(),
            },
            EffectStepDisposition::Run {
                name: "c-pr-and-cron".to_string(),
                attr_path: "packages.x86_64-linux.c".to_string(),
                lock_scope: None,
                drv_hash: "drv-c-1".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
        ])
    );

    // Disallowed branch denies all effects.
    let feature_ctx = EffectTriggerContext {
        branch: "feature/untrusted".to_string(),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: None,
    };
    assert_eq!(
        plan_effects_dag(&policy, &feature_ctx, &observed, &last_succeeded),
        Ok(vec![
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "a-skip".to_string(),
            },
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "b-always".to_string(),
            },
            EffectStepDisposition::SkipBranchNotAllowed {
                name: "c-pr-and-cron".to_string(),
            },
        ])
    );

    // Scheduled cron trigger matches exact cron string.
    let cron_ctx = EffectTriggerContext {
        branch: "main".to_string(),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: Some("0 * * * *".to_string()),
    };
    assert_eq!(
        plan_effects_dag(&policy, &cron_ctx, &observed, &last_succeeded),
        Ok(vec![
            EffectStepDisposition::SkipTriggerMismatch {
                name: "a-skip".to_string(),
            },
            EffectStepDisposition::SkipTriggerMismatch {
                name: "b-always".to_string(),
            },
            EffectStepDisposition::Run {
                name: "c-pr-and-cron".to_string(),
                attr_path: "packages.x86_64-linux.c".to_string(),
                lock_scope: None,
                drv_hash: "drv-c-1".to_string(),
                on_failure: EffectFailureAction::FailOnly,
            },
        ])
    );
}

#[test]
fn plan_effects_dag_errors_when_observed_derivation_missing() {
    let policy = sample_policy();
    let ctx = EffectTriggerContext {
        branch: "main".to_string(),
        is_pull_request: false,
        is_tag: false,
        scheduled_cron: None,
    };
    let result = plan_effects_dag(&policy, &ctx, &BTreeMap::new(), &BTreeMap::new());
    assert_eq!(
        result.err().map(|d| d.code),
        Some("missing_observed_derivation".to_string())
    );
}

#[test]
fn plan_build_reuse_distinguishes_hits_misses_and_newest_hit() {
    let observed = vec![
        ObservedDerivation {
            attr_path: "packages.x86_64-linux.kiln".to_string(),
            drv_hash: "drv-hit".to_string(),
            output_paths: vec!["/nix/store/aaa-kiln".to_string()],
        },
        ObservedDerivation {
            attr_path: "checks.x86_64-linux.clippy".to_string(),
            drv_hash: "drv-miss".to_string(),
            output_paths: vec!["/nix/store/bbb-clippy".to_string()],
        },
    ];
    let cache = vec![
        CachedBuildHit {
            drv_hash: "drv-hit".to_string(),
            output_paths: vec!["/nix/store/older-kiln".to_string()],
            built_at_ms: 1_000,
        },
        CachedBuildHit {
            drv_hash: "drv-hit".to_string(),
            output_paths: vec!["/nix/store/newer-kiln".to_string()],
            built_at_ms: 2_000,
        },
    ];

    assert_eq!(
        plan_build_reuse(&observed, &cache),
        vec![
            BuildReuseDisposition::ReuseCached {
                attr_path: "packages.x86_64-linux.kiln".to_string(),
                drv_hash: "drv-hit".to_string(),
                output_paths: vec!["/nix/store/newer-kiln".to_string()],
            },
            BuildReuseDisposition::MustBuild {
                attr_path: "checks.x86_64-linux.clippy".to_string(),
                drv_hash: "drv-miss".to_string(),
            },
        ]
    );
}

#[test]
fn plan_latest_branch_gc_roots_sanitizes_and_prunes_stale_symlinks() {
    let new_outputs = vec![
        (
            "packages.x86_64-linux.default".to_string(),
            "/nix/store/111-default".to_string(),
        ),
        (
            "checks/clippy".to_string(),
            "/nix/store/222-clippy".to_string(),
        ),
    ];
    let existing = vec![
        "feature-my-branch-v1--packages.x86_64-linux.default".to_string(),
        "feature-my-branch-v1--old-attr".to_string(),
        "feature-my-branch-v1--old-attr".to_string(),
        "other-branch--old-attr".to_string(),
    ];

    let plan = plan_latest_branch_gc_roots("feature/my branch..v1", &new_outputs, &existing);
    assert_eq!(
        plan,
        Ok(GcRootPlan {
            branch_slug: "feature-my-branch-v1".to_string(),
            keep_symlinks: vec![
                (
                    "feature-my-branch-v1--packages.x86_64-linux.default".to_string(),
                    "/nix/store/111-default".to_string(),
                ),
                (
                    "feature-my-branch-v1--checks-clippy".to_string(),
                    "/nix/store/222-clippy".to_string(),
                ),
            ],
            prune_symlinks: vec!["feature-my-branch-v1--old-attr".to_string()],
        })
    );

    for bad_branch in ["", "   ", "..", "///", "."] {
        assert_eq!(
            plan_latest_branch_gc_roots(bad_branch, &new_outputs, &[])
                .err()
                .map(|d| d.code),
            Some("gc_root_empty_slug".to_string()),
            "expected empty slug rejection for {bad_branch:?}"
        );
    }

    let too_many: Vec<(String, String)> = (0..=MAX_GC_ROOTS_PER_BRANCH)
        .map(|idx| (format!("attr-{idx}"), format!("/nix/store/{idx}-out")))
        .collect();
    assert_eq!(
        plan_latest_branch_gc_roots("main", &too_many, &[])
            .err()
            .map(|d| d.code),
        Some("gc_root_limit_exceeded".to_string())
    );

    let colliding = vec![
        ("a/b".to_string(), "/nix/store/1-out".to_string()),
        ("a b".to_string(), "/nix/store/2-out".to_string()),
    ];
    assert_eq!(
        plan_latest_branch_gc_roots("main", &colliding, &[])
            .err()
            .map(|d| d.code),
        Some("gc_root_duplicate_symlink".to_string())
    );
}

fn sample_retention_key() -> RetentionKey {
    RetentionKey {
        repository: "OnixResearch/kiln".to_string(),
        ref_scope: "refs/heads/main".to_string(),
        attr_path: "checks.x86_64-linux.unit".to_string(),
        system: "x86_64-linux".to_string(),
        build_profile: "default".to_string(),
    }
}

fn sample_content_id(ch: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

#[test]
// r[verify kiln.ci.roots.cas_order] r[verify kiln.ci.roots.cas_order.scenario]
fn retention_roots_independent_slots_and_strict_generation_cas_order() {
    let key = sample_retention_key();
    let registry = RetentionRegistry::default();

    // Commit generation 10 to LastGreen through InstallPending -> Verified -> Committed -> ReleasedSuperseded.
    let green_artifacts = RetainedArtifactSet::RealizedOutputs {
        drv_path: Some("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-unit.drv".to_string()),
        output_paths: vec!["/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-unit".to_string()],
        log_ref: Some("log://runs/10/unit".to_string()),
    };
    let Ok(RootSwapBeginOutcome::InstallPending(tx10)) = begin_root_swap(
        &registry,
        key.clone(),
        RetentionSlot::LastGreen,
        RunGeneration::new(10),
        green_artifacts.clone(),
    ) else {
        unreachable!("expected InstallPending for gen 10");
    };
    let tx10 = *tx10;
    assert_eq!(tx10.phase, RootSwapPhase::InstallPending);
    assert_eq!(tx10.planned_links.len(), 2);

    // Unverified commit MUST be rejected.
    assert_eq!(
        commit_root_swap(&registry, tx10.clone())
            .err()
            .map(|d| d.code),
        Some("root_swap_unverified_commit".to_string())
    );

    // Partial verification MUST fail closed.
    assert_eq!(
        verify_root_swap(tx10.clone(), &[]).err().map(|d| d.code),
        Some("root_swap_verification_failed".to_string())
    );

    let Ok(tx10_verified) = verify_root_swap(tx10.clone(), &tx10.planned_links) else {
        unreachable!("expected verify_root_swap to succeed");
    };
    assert_eq!(tx10_verified.phase, RootSwapPhase::Verified);

    let Ok((
        registry,
        tx10_committed,
        RootSwapCommitOutcome::Committed {
            release_superseded_links,
        },
    )) = commit_root_swap(&registry, tx10_verified)
    else {
        unreachable!("expected commit_root_swap to succeed");
    };
    assert!(release_superseded_links.is_empty());

    let Ok(tx10_done) = complete_root_release(tx10_committed, &BTreeSet::new()) else {
        unreachable!("expected complete_root_release to succeed");
    };
    assert_eq!(tx10_done.phase, RootSwapPhase::ReleasedSuperseded);

    // Out-of-order older generation 9 finishing later MUST NOT overwrite LastGreen.
    let older_green = RetainedArtifactSet::RealizedOutputs {
        drv_path: None,
        output_paths: vec!["/nix/store/cccccccccccccccccccccccccccccccc-old".to_string()],
        log_ref: None,
    };
    assert_eq!(
        begin_root_swap(
            &registry,
            key.clone(),
            RetentionSlot::LastGreen,
            RunGeneration::new(9),
            older_green,
        ),
        Ok(RootSwapBeginOutcome::RejectedStaleGeneration {
            current_generation: RunGeneration::new(10),
            attempted_generation: RunGeneration::new(9),
        })
    );
    assert_eq!(
        registry
            .pointer(&key, RetentionSlot::LastGreen)
            .map(|p| p.generation),
        Some(RunGeneration::new(10))
    );

    // Independent LastFailed slot accepts failed realization with NO output path.
    let failed_artifacts = RetainedArtifactSet::FailedRealization {
        drv_path: "/nix/store/dddddddddddddddddddddddddddddddd-unit.drv".to_string(),
        input_paths: vec!["/nix/store/eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee-src".to_string()],
        realized_siblings: vec!["/nix/store/ffffffffffffffffffffffffffffffff-dep".to_string()],
        log_ref: Some("log://runs/11/unit-stderr".to_string()),
    };
    let Ok(RootSwapBeginOutcome::InstallPending(tx11)) = begin_root_swap(
        &registry,
        key.clone(),
        RetentionSlot::LastFailed,
        RunGeneration::new(11),
        failed_artifacts,
    ) else {
        unreachable!("expected InstallPending for gen 11 LastFailed");
    };
    let tx11 = *tx11;
    assert_eq!(tx11.planned_links.len(), 3);
    let Ok(tx11_verified) = verify_root_swap(tx11.clone(), &tx11.planned_links) else {
        unreachable!("expected gen 11 verification");
    };
    let Ok((registry, _, RootSwapCommitOutcome::Committed { .. })) =
        commit_root_swap(&registry, tx11_verified)
    else {
        unreachable!("expected gen 11 commit");
    };

    // LastGreen remains at gen 10 while LastFailed is at gen 11.
    assert_eq!(
        registry
            .pointer(&key, RetentionSlot::LastGreen)
            .map(|p| p.generation),
        Some(RunGeneration::new(10))
    );
    assert_eq!(
        registry
            .pointer(&key, RetentionSlot::LastFailed)
            .map(|p| p.generation),
        Some(RunGeneration::new(11))
    );
}

#[test]
// r[verify kiln.ci.roots.gc_crash_safe]
fn retention_roots_concurrent_cas_race_eval_failure_and_reconciliation() {
    let key = sample_retention_key();
    let registry = RetentionRegistry::default();

    // Both gen 9 and gen 10 begin against empty registry concurrently.
    let artifacts9 = RetainedArtifactSet::EvalFailure {
        source_path: Some("/nix/store/11111111111111111111111111111111-source".to_string()),
        diagnostics_ref: "diag://eval/9".to_string(),
    };
    let artifacts10 = RetainedArtifactSet::EvalFailure {
        source_path: None,
        diagnostics_ref: "diag://eval/10".to_string(),
    };
    let Ok(RootSwapBeginOutcome::InstallPending(tx9)) = begin_root_swap(
        &registry,
        key.clone(),
        RetentionSlot::LastFailed,
        RunGeneration::new(9),
        artifacts9,
    ) else {
        unreachable!("expected tx9");
    };
    let tx9 = *tx9;
    let Ok(RootSwapBeginOutcome::InstallPending(tx10)) = begin_root_swap(
        &registry,
        key.clone(),
        RetentionSlot::LastFailed,
        RunGeneration::new(10),
        artifacts10,
    ) else {
        unreachable!("expected tx10");
    };
    let tx10 = *tx10;
    assert!(tx10.planned_links.is_empty());

    let Ok(tx9_v) = verify_root_swap(tx9.clone(), &tx9.planned_links) else {
        unreachable!("expected tx9 verify");
    };
    let Ok(tx10_v) = verify_root_swap(tx10.clone(), &tx10.planned_links) else {
        unreachable!("expected tx10 verify");
    };

    // Gen 10 commits first.
    let Ok((registry, _, RootSwapCommitOutcome::Committed { .. })) =
        commit_root_swap(&registry, tx10_v)
    else {
        unreachable!("expected tx10 commit");
    };

    // Gen 9 tries to commit afterward -> SupersededByNewer with candidate links to clean up.
    let Ok((
        registry_after,
        _,
        RootSwapCommitOutcome::SupersededByNewer {
            winning_generation,
            cleanup_candidate_links,
        },
    )) = commit_root_swap(&registry, tx9_v)
    else {
        unreachable!("expected SupersededByNewer");
    };
    assert_eq!(winning_generation, RunGeneration::new(10));
    assert_eq!(registry_after, registry);
    assert_eq!(cleanup_candidate_links.len(), 1);

    // Reconciliation flags orphan from crashed candidate and keeps valid committed roots.
    let green_out = RetainedArtifactSet::RealizedOutputs {
        drv_path: None,
        output_paths: vec!["/nix/store/22222222222222222222222222222222-green".to_string()],
        log_ref: None,
    };
    let Ok(RootSwapBeginOutcome::InstallPending(tx12)) = begin_root_swap(
        &registry,
        key.clone(),
        RetentionSlot::LastGreen,
        RunGeneration::new(12),
        green_out,
    ) else {
        unreachable!("expected tx12");
    };
    let tx12 = *tx12;
    let Ok(tx12_v) = verify_root_swap(tx12.clone(), &tx12.planned_links) else {
        unreachable!("expected tx12 verify");
    };
    let Ok((registry, _, _)) = commit_root_swap(&registry, tx12_v) else {
        unreachable!("expected tx12 commit");
    };
    let Some(committed_link) = tx12.planned_links.first() else {
        unreachable!("expected committed link");
    };
    let plan = plan_root_reconciliation(
        &registry,
        &[
            ReconcileRootEntry {
                link_name: committed_link.link_name.clone(),
                target_store_path: committed_link.target_store_path.clone(),
                target_exists: true,
            },
            ReconcileRootEntry {
                link_name: "kiln-attr-root-orphan-g9-00".to_string(),
                target_store_path: "/nix/store/11111111111111111111111111111111-source".to_string(),
                target_exists: true,
            },
        ],
    );
    assert_eq!(plan.keep_links, vec![committed_link.link_name.clone()]);
    assert_eq!(
        plan.unlink_orphans,
        vec!["kiln-attr-root-orphan-g9-00".to_string()]
    );
    assert!(plan.broken_committed_links.is_empty());
}

fn sample_effect_auth_request() -> EffectAuthorizationRequest {
    let candidate_id = sample_content_id('a');
    let policy_digest = sample_content_id('b');
    let approval_digest = sample_content_id('c');
    let lease_id = sample_content_id('d');
    EffectAuthorizationRequest {
        repository: "OnixResearch/kiln".to_string(),
        candidate_id: candidate_id.clone(),
        effect_name: "deploy-staging".to_string(),
        attr_path: "effects.x86_64-linux.deploy-staging".to_string(),
        drv_hash: "drv-deploy-staging-001".to_string(),
        target_id: "staging-gateway".to_string(),
        now_ms: 1_800_000_000_000,
        source_trust: SourceTrustFact::TrustedCanonicalRef {
            repository: "OnixResearch/kiln".to_string(),
            canonical_ref: "refs/heads/main".to_string(),
        },
        policy: ReviewedPolicyEvidence {
            policy_digest,
            reviewed: true,
            allowed_ref_patterns: vec!["main".to_string()],
            allowed_audiences: vec!["kiln://effects/OnixResearch/kiln".to_string()],
            approval_required: true,
        },
        approval: Some(EffectApprovalEvidence {
            approval_digest,
            candidate_id: candidate_id.clone(),
            effect_name: "deploy-staging".to_string(),
            approved_by: "brittonr".to_string(),
        }),
        required_dependencies: vec!["checks.x86_64-linux.unit".to_string()],
        dependency_evidence: vec![CandidateDependencyEvidence {
            dependency_name: "checks.x86_64-linux.unit".to_string(),
            candidate_id,
            outcome: DependencyOutcome::Green,
        }],
        workload_identity: ScopedWorkloadIdentity {
            subject: "kiln:repo:OnixResearch/kiln:ref:refs/heads/main:effect:deploy-staging"
                .to_string(),
            audience: "kiln://effects/OnixResearch/kiln".to_string(),
            repository: "OnixResearch/kiln".to_string(),
            canonical_ref: "refs/heads/main".to_string(),
            effect_name: "deploy-staging".to_string(),
            issued_at_ms: 1_799_999_990_000,
            expires_at_ms: 1_800_000_600_000,
        },
        required_leases: vec![RequiredResourceLease {
            resource: "deploy/staging".to_string(),
            mode: EffectLockMode::Exclusive,
        }],
        lease_proofs: vec![FencedResourceLeaseProof {
            lease_identity: lease_id,
            resource: "deploy/staging".to_string(),
            mode: EffectLockMode::Exclusive,
            lease_fence: 7,
            current_authority_fence: 7,
            expires_at_ms: 1_800_001_800_000,
            active: true,
        }],
        surface_metadata: EffectSurfaceMetadata {
            eval_inputs: BTreeMap::from([("target_env".to_string(), "staging".to_string())]),
            step_properties: BTreeMap::from([("profile".to_string(), "default".to_string())]),
            log_metadata: BTreeMap::from([("run_gen".to_string(), "42".to_string())]),
            forbidden_secret_values: vec!["super-secret-deploy-key-xyz".to_string()],
        },
    }
}

#[test]
// r[verify kiln.ci.effects.witness] r[verify kiln.ci.effects.witness.scenario]
fn authorize_effect_mints_sealed_witness_and_enforces_all_invariants() {
    let req = sample_effect_auth_request();
    let Ok(witness) = authorize_effect(&req) else {
        unreachable!("expected valid request to mint AuthorizedEffect");
    };
    assert_eq!(witness.repository(), "OnixResearch/kiln");
    assert_eq!(witness.canonical_ref(), "refs/heads/main");
    assert_eq!(witness.effect_name(), "deploy-staging");
    assert_eq!(witness.target_id(), "staging-gateway");
    assert_eq!(witness.highest_fence(), 7);
    assert!(witness.approval_digest().is_some());

    // Deterministic operation identity across identical re-authorizations.
    let Ok(witness2) = authorize_effect(&req) else {
        unreachable!("expected deterministic re-authorization");
    };
    assert_eq!(witness.operation_id(), witness2.operation_id());

    // Fork PR MUST be denied.
    let mut fork_req = sample_effect_auth_request();
    fork_req.source_trust = SourceTrustFact::ForkPullRequest {
        source_repository: "attacker/kiln".to_string(),
        target_repository: "OnixResearch/kiln".to_string(),
        pull_request_number: 404,
    };
    assert_eq!(
        authorize_effect(&fork_req),
        Err(EffectDenial::ForkPullRequestDenied {
            source_repository: "attacker/kiln".to_string(),
            target_repository: "OnixResearch/kiln".to_string(),
            pull_request_number: 404,
        })
    );

    // Stale fence MUST be denied.
    let mut stale_fence = sample_effect_auth_request();
    if let Some(proof) = stale_fence.lease_proofs.first_mut() {
        proof.current_authority_fence = 8;
    }
    assert_eq!(
        authorize_effect(&stale_fence),
        Err(EffectDenial::StaleFence {
            resource: "deploy/staging".to_string(),
            lease_fence: 7,
            current_authority_fence: 8,
        })
    );

    // Non-green dependency MUST be denied.
    let mut red_dep = sample_effect_auth_request();
    if let Some(dep) = red_dep.dependency_evidence.first_mut() {
        dep.outcome = DependencyOutcome::Failed;
    }
    assert_eq!(
        authorize_effect(&red_dep),
        Err(EffectDenial::DependencyNotGreen {
            dependency_name: "checks.x86_64-linux.unit".to_string(),
            outcome: DependencyOutcome::Failed,
        })
    );

    // Dependency from stale candidate MUST be denied.
    let mut wrong_cand_dep = sample_effect_auth_request();
    let other_candidate = sample_content_id('f');
    if let Some(dep) = wrong_cand_dep.dependency_evidence.first_mut() {
        dep.candidate_id = other_candidate.clone();
    }
    assert_eq!(
        authorize_effect(&wrong_cand_dep),
        Err(EffectDenial::DependencyCandidateMismatch {
            dependency_name: "checks.x86_64-linux.unit".to_string(),
            expected: sample_content_id('a'),
            actual: other_candidate,
        })
    );

    // Missing approval when required MUST be denied.
    let mut missing_approval = sample_effect_auth_request();
    missing_approval.approval = None;
    assert_eq!(
        authorize_effect(&missing_approval),
        Err(EffectDenial::ApprovalRequired)
    );

    // Expired workload identity MUST be denied.
    let mut expired_wl = sample_effect_auth_request();
    expired_wl.workload_identity.expires_at_ms = expired_wl.now_ms;
    assert_eq!(
        authorize_effect(&expired_wl),
        Err(EffectDenial::WorkloadIdentityExpired {
            expires_at_ms: expired_wl.now_ms,
            now_ms: expired_wl.now_ms,
        })
    );

    // Secret in eval inputs, step properties, or log metadata MUST be denied without echoing secret.
    let mut secret_in_eval = sample_effect_auth_request();
    secret_in_eval.surface_metadata.eval_inputs.insert(
        "deploy_arg".to_string(),
        "prefix-super-secret-deploy-key-xyz".to_string(),
    );
    assert_eq!(
        authorize_effect(&secret_in_eval),
        Err(EffectDenial::SecretLeakDetected {
            surface: EffectMetadataSurface::EvalInputs,
            key: "deploy_arg".to_string(),
        })
    );

    let mut secret_key_in_props = sample_effect_auth_request();
    secret_key_in_props
        .surface_metadata
        .step_properties
        .insert("DEPLOY_API_TOKEN".to_string(), "opaque".to_string());
    assert_eq!(
        authorize_effect(&secret_key_in_props),
        Err(EffectDenial::SecretLeakDetected {
            surface: EffectMetadataSurface::StepProperties,
            key: "DEPLOY_API_TOKEN".to_string(),
        })
    );

    let mut secret_prefix_in_logs = sample_effect_auth_request();
    secret_prefix_in_logs
        .surface_metadata
        .log_metadata
        .insert("note".to_string(), "using ghp_1234567890abcdef".to_string());
    assert_eq!(
        authorize_effect(&secret_prefix_in_logs),
        Err(EffectDenial::SecretLeakDetected {
            surface: EffectMetadataSurface::LogMetadata,
            key: "note".to_string(),
        })
    );
}
