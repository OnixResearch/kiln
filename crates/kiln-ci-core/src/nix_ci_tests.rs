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
