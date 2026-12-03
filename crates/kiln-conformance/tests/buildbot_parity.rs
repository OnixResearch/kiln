use kiln_core::parity_cutover::{
    ActiveWriterAuthority, AggregateGateDecision, AttrOutcomeKind, AttributeObservation,
    CiRunObservation, CutoverConfig, CutoverEvent, CutoverPhase, DEFAULT_CUTOVER_CONTEXT,
    DEFAULT_LEGACY_CONTEXT, DEFAULT_SHADOW_CONTEXT, DependencyOutcome, ExplainedDivergence,
    HistoricalArchiveReceipt, HostDeployMethod, LegacyBuilder, LegacyCacheWriter,
    LegacyCiInventory, LegacyCredentialScope, LegacyDeployEffect, LegacyGcRootPrefix,
    LegacySchedule, ParityDivergenceKind, PostRetirementSmokeCheck, PreservedInfrastructureStatus,
    ReplacementRootProof, RequiredContextRecord, RetirementActionKind, RetirementPlan,
    RetirementVerifier, RollbackOwner, RunCategory, ShadowCacheAccess, ShadowDrillEvidence,
    ShadowDrillKind, ShadowEffectsPolicy, ShadowIsolationPolicy, ShadowParityComparator,
    ShadowParityQualification, ShadowSideEffectAttempt, ShadowSideEffectKind,
    SingleWriterCutoverMachine,
};
use kiln_core::types::{BLAKE3_HEX_BYTES, CoreResult};

fn digest(ch: char) -> String {
    std::iter::repeat_n(ch, BLAKE3_HEX_BYTES).collect()
}

fn onix_core_shadow_policy() -> ShadowIsolationPolicy {
    ShadowIsolationPolicy {
        shadow_context: DEFAULT_SHADOW_CONTEXT.to_string(),
        legacy_context: DEFAULT_LEGACY_CONTEXT.to_string(),
        production_context: DEFAULT_CUTOVER_CONTEXT.to_string(),
        shadow_gc_root_prefix: "/nix/var/nix/gcroots/kiln-shadow".to_string(),
        legacy_gc_root_prefixes: vec![
            "/var/www/buildbot/nix-outputs".to_string(),
            "/nix/var/nix/gcroots/per-user/buildbot".to_string(),
        ],
        production_gc_root_prefix: "/nix/var/nix/gcroots/kiln".to_string(),
        cache_access: ShadowCacheAccess::ReadOnly,
        production_effects: ShadowEffectsPolicy::Disabled,
    }
}

fn onix_core_inventory() -> LegacyCiInventory {
    LegacyCiInventory {
        inventory_id: "onix-core-legacy-buildbot-2026-12-03".to_string(),
        builders: vec![LegacyBuilder {
            name: "aspen1-buildbot".to_string(),
            host: "aspen1".to_string(),
            role: "master+worker".to_string(),
            systems: vec![
                "x86_64-linux".to_string(),
                "aarch64-darwin".to_string(),
                "aarch64-linux".to_string(),
            ],
            worker_slots: 16,
            eval_workers: 8,
        }],
        schedules: vec![LegacySchedule {
            name: "flake-update".to_string(),
            repository: "onixcomputer/onix-core".to_string(),
            schedule_expression: "Mon,Thu 04:00 UTC".to_string(),
            target: "herculesCI.onSchedule.flake-update.outputs.effects.update".to_string(),
        }],
        required_contexts: vec![
            RequiredContextRecord {
                repository: "onixcomputer/onix-core".to_string(),
                branch: "main".to_string(),
                context_name: DEFAULT_LEGACY_CONTEXT.to_string(),
            },
            RequiredContextRecord {
                repository: "OnixResearch/kiln".to_string(),
                branch: "main".to_string(),
                context_name: DEFAULT_LEGACY_CONTEXT.to_string(),
            },
        ],
        cache_writers: vec![
            LegacyCacheWriter {
                name: "aspen1-harmonia".to_string(),
                host: "aspen1".to_string(),
                endpoint: "http://100.100.103.95:5000".to_string(),
                signing_key_scope: "nix-signing-key:aspen1".to_string(),
            },
            LegacyCacheWriter {
                name: "aspen1-niks3".to_string(),
                host: "aspen1".to_string(),
                endpoint: "http://100.100.103.95:39400".to_string(),
                signing_key_scope: "niks3-nix-cache-api".to_string(),
            },
        ],
        gc_root_prefixes: vec![
            LegacyGcRootPrefix {
                host: "aspen1".to_string(),
                prefix: "/var/www/buildbot/nix-outputs/".to_string(),
                owner_service: "buildbot-master".to_string(),
            },
            LegacyGcRootPrefix {
                host: "aspen1".to_string(),
                prefix: "/nix/var/nix/gcroots/per-user/buildbot".to_string(),
                owner_service: "buildbot-worker".to_string(),
            },
        ],
        deploy_effects: vec![LegacyDeployEffect {
            name: "flake-update".to_string(),
            repository: "onixcomputer/onix-core".to_string(),
            trigger: "herculesCI.onSchedule".to_string(),
            credential_scope: "onix-effects-secrets".to_string(),
        }],
        credential_scopes: vec![
            LegacyCredentialScope {
                name: "buildbot-github".to_string(),
                host: "aspen1".to_string(),
                secret_store: "clan-vars".to_string(),
                scopes: vec![
                    "github:app-secret-key".to_string(),
                    "github:oauth-secret".to_string(),
                    "github:webhook-secret".to_string(),
                ],
            },
            LegacyCredentialScope {
                name: "buildbot-worker".to_string(),
                host: "aspen1".to_string(),
                secret_store: "clan-vars".to_string(),
                scopes: vec!["worker:password".to_string(), "worker:workers-json".to_string()],
            },
            LegacyCredentialScope {
                name: "onix-effects-secrets".to_string(),
                host: "aspen1".to_string(),
                secret_store: "clan-vars".to_string(),
                scopes: vec![
                    "github:contents:write".to_string(),
                    "github:pull_requests:write".to_string(),
                ],
            },
            LegacyCredentialScope {
                name: "nix-signing-key:aspen1".to_string(),
                host: "aspen1".to_string(),
                secret_store: "clan-vars".to_string(),
                scopes: vec!["nix:sign-local-store".to_string()],
            },
            LegacyCredentialScope {
                name: "niks3-nix-cache-api".to_string(),
                host: "aspen1".to_string(),
                secret_store: "clan-vars-shared".to_string(),
                scopes: vec!["niks3:upload".to_string()],
            },
        ],
        consumers: vec![
            "onixcomputer/onix-core".to_string(),
            "OnixResearch/kiln".to_string(),
        ],
        rollback_owner: RollbackOwner {
            handle: "brittonr".to_string(),
            escalation_channel: "bots.announce".to_string(),
        },
    }
}

fn attr(
    attr_path: &str,
    system: &str,
    outcome: AttrOutcomeKind,
    deps: Vec<(&str, AttrOutcomeKind)>,
    finish_sequence: u64,
    raw_log_excerpt: &str,
) -> AttributeObservation {
    AttributeObservation {
        attr_path: attr_path.to_string(),
        system: system.to_string(),
        outcome,
        dependencies: deps
            .into_iter()
            .map(|(dep_attr, dep_outcome)| DependencyOutcome {
                dep_attr: dep_attr.to_string(),
                outcome: dep_outcome,
            })
            .collect(),
        finish_sequence,
        raw_log_excerpt: raw_log_excerpt.to_string(),
    }
}

fn make_pair(
    category: RunCategory,
    revision: &str,
    aggregate: AggregateGateDecision,
    legacy_attrs: Vec<AttributeObservation>,
    shadow_attrs: Vec<AttributeObservation>,
    legacy_retained: Vec<&str>,
    shadow_retained: Vec<&str>,
) -> (CiRunObservation, CiRunObservation) {
    let legacy = CiRunObservation {
        repository: "onixcomputer/onix-core".to_string(),
        revision_id: revision.to_string(),
        category,
        status_context: DEFAULT_LEGACY_CONTEXT.to_string(),
        gc_root_prefix: "/var/www/buildbot/nix-outputs".to_string(),
        aggregate_decision: aggregate,
        attributes: legacy_attrs,
        retained_objects: legacy_retained.into_iter().map(str::to_string).collect(),
        side_effect_attempts: Vec::new(),
    };
    let shadow = CiRunObservation {
        repository: "onixcomputer/onix-core".to_string(),
        revision_id: revision.to_string(),
        category,
        status_context: DEFAULT_SHADOW_CONTEXT.to_string(),
        gc_root_prefix: "/nix/var/nix/gcroots/kiln-shadow".to_string(),
        aggregate_decision: aggregate,
        attributes: shadow_attrs,
        retained_objects: shadow_retained.into_iter().map(str::to_string).collect(),
        side_effect_attempts: Vec::new(),
    };
    (legacy, shadow)
}

fn passing_drills() -> Vec<ShadowDrillEvidence> {
    vec![
        ShadowDrillEvidence {
            kind: ShadowDrillKind::CoordinatorRestart,
            passed: true,
            receipt_blake3: digest('1'),
        },
        ShadowDrillEvidence {
            kind: ShadowDrillKind::GcDuringSwap,
            passed: true,
            receipt_blake3: digest('2'),
        },
        ShadowDrillEvidence {
            kind: ShadowDrillKind::ForgeRateLimit,
            passed: true,
            receipt_blake3: digest('3'),
        },
        ShadowDrillEvidence {
            kind: ShadowDrillKind::RollbackDrill,
            passed: true,
            receipt_blake3: digest('4'),
        },
    ]
}

fn qualify_full_shadow_matrix() -> CoreResult<ShadowParityQualification> {
    let comparator = ShadowParityComparator::new(onix_core_shadow_policy())?;

    let (pr_legacy, pr_shadow) = make_pair(
        RunCategory::PullRequest,
        "rev-pr-101",
        AggregateGateDecision::Green,
        vec![
            attr(
                "checks.x86_64-linux.machine-aspen1",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                vec![
                    ("checks.x86_64-linux.nickel-inventory", AttrOutcomeKind::Passed),
                    ("checks.x86_64-linux.vars-check", AttrOutcomeKind::Passed),
                ],
                1,
                "buildbot-worker[aspen1]: build succeeded in 41.2s",
            ),
            attr(
                "checks.x86_64-linux.machine-britton-desktop",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                vec![("checks.x86_64-linux.vars-check", AttrOutcomeKind::Passed)],
                2,
                "buildbot-worker[aspen1]: build succeeded in 58.9s",
            ),
        ],
        // Reordered attributes, reordered dependencies, different finish sequences, and different log text.
        vec![
            attr(
                "checks.x86_64-linux.machine-britton-desktop",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                vec![("checks.x86_64-linux.vars-check", AttrOutcomeKind::Passed)],
                99,
                "kiln-shadow: realized via remote builder aspen2 in 39.4s",
            ),
            attr(
                "checks.x86_64-linux.machine-aspen1",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                vec![
                    ("checks.x86_64-linux.vars-check", AttrOutcomeKind::Passed),
                    ("checks.x86_64-linux.nickel-inventory", AttrOutcomeKind::Passed),
                ],
                104,
                "kiln-shadow: substituted from read-only cache",
            ),
        ],
        vec![
            "/nix/store/aaa-aspen1-toplevel",
            "/nix/store/bbb-desktop-toplevel",
        ],
        vec![
            "/nix/store/bbb-desktop-toplevel",
            "/nix/store/aaa-aspen1-toplevel",
        ],
    );

    let (main_legacy, main_shadow) = make_pair(
        RunCategory::DefaultBranch,
        "rev-main-202",
        AggregateGateDecision::Green,
        vec![attr(
            "checks.x86_64-linux.package-kiln",
            "x86_64-linux",
            AttrOutcomeKind::Passed,
            Vec::new(),
            1,
            "legacy main log",
        )],
        vec![attr(
            "checks.x86_64-linux.package-kiln",
            "x86_64-linux",
            AttrOutcomeKind::Passed,
            Vec::new(),
            7,
            "kiln main log",
        )],
        vec!["/nix/store/ccc-kiln-pkg"],
        vec!["/nix/store/ccc-kiln-pkg"],
    );

    let (nightly_legacy, nightly_shadow) = make_pair(
        RunCategory::Nightly,
        "rev-nightly-303",
        AggregateGateDecision::Green,
        vec![attr(
            "checks.x86_64-linux.vm-monitoring-stack",
            "x86_64-linux",
            AttrOutcomeKind::Passed,
            Vec::new(),
            1,
            "legacy nightly vm test",
        )],
        vec![attr(
            "checks.x86_64-linux.vm-monitoring-stack",
            "x86_64-linux",
            AttrOutcomeKind::Passed,
            Vec::new(),
            3,
            "kiln nightly vm test",
        )],
        vec!["/nix/store/ddd-vm-monitoring"],
        vec!["/nix/store/ddd-vm-monitoring"],
    );

    let (failed_legacy, failed_shadow) = make_pair(
        RunCategory::Failed,
        "rev-fail-404",
        AggregateGateDecision::Red,
        vec![
            attr(
                "checks.x86_64-linux.broken-eval",
                "x86_64-linux",
                AttrOutcomeKind::EvalError,
                Vec::new(),
                1,
                "error: attribute 'missing' missing",
            ),
            attr(
                "checks.x86_64-linux.downstream-check",
                "x86_64-linux",
                AttrOutcomeKind::DependencyFailed,
                vec![("checks.x86_64-linux.broken-eval", AttrOutcomeKind::EvalError)],
                2,
                "skipped due to failed dep",
            ),
        ],
        vec![
            attr(
                "checks.x86_64-linux.downstream-check",
                "x86_64-linux",
                AttrOutcomeKind::DependencyFailed,
                vec![("checks.x86_64-linux.broken-eval", AttrOutcomeKind::EvalError)],
                12,
                "kiln: dependency_failed",
            ),
            attr(
                "checks.x86_64-linux.broken-eval",
                "x86_64-linux",
                AttrOutcomeKind::EvalError,
                Vec::new(),
                11,
                "kiln: nix-eval-jobs returned eval error",
            ),
        ],
        Vec::new(),
        Vec::new(),
    );

    let (cancelled_legacy, cancelled_shadow) = make_pair(
        RunCategory::Cancelled,
        "rev-cancel-505",
        AggregateGateDecision::Cancelled,
        vec![attr(
            "checks.x86_64-linux.long-vm-test",
            "x86_64-linux",
            AttrOutcomeKind::Cancelled,
            Vec::new(),
            1,
            "superseded by newer push",
        )],
        vec![attr(
            "checks.x86_64-linux.long-vm-test",
            "x86_64-linux",
            AttrOutcomeKind::Cancelled,
            Vec::new(),
            2,
            "kiln: cancelled on supersede",
        )],
        Vec::new(),
        Vec::new(),
    );

    let (multiarch_legacy, multiarch_shadow) = make_pair(
        RunCategory::MultiArch,
        "rev-multiarch-606",
        AggregateGateDecision::Green,
        vec![
            attr(
                "checks.x86_64-linux.machine-aspen1",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                1,
                "x86_64 ok",
            ),
            attr(
                "checks.aarch64-linux.machine-spark-6d1b",
                "aarch64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                2,
                "aarch64-linux ok",
            ),
            attr(
                "checks.aarch64-darwin.machine-britton-air",
                "aarch64-darwin",
                AttrOutcomeKind::Skipped,
                Vec::new(),
                3,
                "darwin skipped when builder offline",
            ),
        ],
        vec![
            attr(
                "checks.aarch64-darwin.machine-britton-air",
                "aarch64-darwin",
                AttrOutcomeKind::Skipped,
                Vec::new(),
                10,
                "kiln: skipped darwin",
            ),
            attr(
                "checks.aarch64-linux.machine-spark-6d1b",
                "aarch64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                20,
                "kiln: aarch64-linux realized",
            ),
            attr(
                "checks.x86_64-linux.machine-aspen1",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                30,
                "kiln: x86_64-linux realized",
            ),
        ],
        vec![
            "/nix/store/eee-aspen1-x86_64",
            "/nix/store/fff-spark-aarch64",
        ],
        vec![
            "/nix/store/fff-spark-aarch64",
            "/nix/store/eee-aspen1-x86_64",
        ],
    );

    let pairs = [
        (&pr_legacy, &pr_shadow),
        (&main_legacy, &main_shadow),
        (&nightly_legacy, &nightly_shadow),
        (&failed_legacy, &failed_shadow),
        (&cancelled_legacy, &cancelled_shadow),
        (&multiarch_legacy, &multiarch_shadow),
    ];

    comparator.qualify_batch(&pairs, &[], &passing_drills())
}

fn onix_deploy_main(host: &str) -> HostDeployMethod {
    HostDeployMethod::OnixDeployFromMain {
        host: host.to_string(),
        branch: "main".to_string(),
        main_revision: "git-main-9f8e7d6".to_string(),
        prev_gen_rollback_armed: true,
    }
}

fn valid_retirement_plan() -> RetirementPlan {
    RetirementPlan {
        rollback_window_elapsed: true,
        regressions_during_window: 0,
        cut_over_repositories: vec![
            "onixcomputer/onix-core".to_string(),
            "OnixResearch/kiln".to_string(),
        ],
        kiln_gc_root_prefix: "/nix/var/nix/gcroots/kiln".to_string(),
        legacy_gc_root_prefixes: vec![
            "/var/www/buildbot/nix-outputs".to_string(),
            "/nix/var/nix/gcroots/per-user/buildbot".to_string(),
        ],
        replacement_roots: vec![
            ReplacementRootProof {
                repository: "onixcomputer/onix-core".to_string(),
                branch_or_ref: "main".to_string(),
                store_host: "aspen1".to_string(),
                kiln_root_path: "/nix/var/nix/gcroots/kiln/onix-core/main--machine-aspen1"
                    .to_string(),
                target_store_path: "/nix/store/0123456789abcdef-nixos-system-aspen1".to_string(),
                resolved_in_store: true,
                covers_latest_green: true,
            },
            ReplacementRootProof {
                repository: "OnixResearch/kiln".to_string(),
                branch_or_ref: "main".to_string(),
                store_host: "aspen1".to_string(),
                kiln_root_path: "/nix/var/nix/gcroots/kiln/kiln/main--checks".to_string(),
                target_store_path: "/nix/store/fedcba9876543210-kiln-checks".to_string(),
                resolved_in_store: true,
                covers_latest_green: true,
            },
        ],
        archive_receipts: vec![
            HistoricalArchiveReceipt {
                repository: "onixcomputer/onix-core".to_string(),
                archive_uri: "s3://onix-ci-archive/buildbot/onix-core-2026-12.tar.zst".to_string(),
                record_count: 1420,
                receipt_blake3: digest('a'),
                verified: true,
            },
            HistoricalArchiveReceipt {
                repository: "OnixResearch/kiln".to_string(),
                archive_uri: "s3://onix-ci-archive/buildbot/kiln-2026-12.tar.zst".to_string(),
                record_count: 890,
                receipt_blake3: digest('b'),
                verified: true,
            },
        ],
        preserved_infrastructure: PreservedInfrastructureStatus {
            nix_daemon_active: true,
            remote_builders_configured: true,
            kiln_adapter_nix_operational: true,
            kiln_ci_gating_active: true,
        },
        planned_actions: vec![
            RetirementActionKind::UnlinkLegacyGcRoot {
                host: "aspen1".to_string(),
                path: "/var/www/buildbot/nix-outputs/onix-core-main".to_string(),
            },
            RetirementActionKind::DisableLegacySystemdUnit {
                host: "aspen1".to_string(),
                unit: "buildbot-master.service".to_string(),
            },
            RetirementActionKind::DisableLegacySystemdUnit {
                host: "aspen1".to_string(),
                unit: "buildbot-worker.service".to_string(),
            },
            RetirementActionKind::RemoveLegacyWebhook {
                repository: "onixcomputer/onix-core".to_string(),
                webhook_id: "gh-hook-buildbot-blr-dev".to_string(),
            },
            RetirementActionKind::RemoveLegacySecret {
                host: "aspen1".to_string(),
                secret_scope: "buildbot-github".to_string(),
            },
            RetirementActionKind::RemoveLegacySecret {
                host: "aspen1".to_string(),
                secret_scope: "buildbot-worker".to_string(),
            },
            RetirementActionKind::RemoveLegacySecret {
                host: "aspen1".to_string(),
                secret_scope: "onix-effects-secrets".to_string(),
            },
            RetirementActionKind::CloseLegacyFirewallPort {
                host: "aspen1".to_string(),
                port: 80,
            },
            RetirementActionKind::RemoveLegacyWrapper {
                repository: "onixcomputer/onix-core".to_string(),
                wrapper_name: "modules/buildbot/effects-package.nix".to_string(),
            },
        ],
        host_deploy: onix_deploy_main("aspen1"),
    }
}

// ============================================================================
// Inventory tests
// ============================================================================

#[test]
fn legacy_ci_inventory_validates_and_rejects_broken_references() -> CoreResult<()> {
    let valid = onix_core_inventory();
    let digest_a = valid.canonical_digest()?;
    assert_eq!(digest_a.len(), BLAKE3_HEX_BYTES);

    let mut reordered = valid.clone();
    reordered.cache_writers.reverse();
    reordered.required_contexts.reverse();
    reordered.credential_scopes.reverse();
    assert_eq!(digest_a, reordered.canonical_digest()?);

    // Negative: cache writer referencing undeclared credential scope must fail closed.
    let mut bad_cache_ref = valid.clone();
    if let Some(writer) = bad_cache_ref.cache_writers.first_mut() {
        writer.signing_key_scope = "undeclared-signing-key".to_string();
    }
    let err = bad_cache_ref.validate().err();
    assert!(matches!(err, Some(d) if d.code == "inventory_unknown_credential_scope"));

    // Negative: deploy effect referencing undeclared credential scope must fail closed.
    let mut bad_effect_ref = valid.clone();
    if let Some(effect) = bad_effect_ref.deploy_effects.first_mut() {
        effect.credential_scope = "missing-pat".to_string();
    }
    let err = bad_effect_ref.validate().err();
    assert!(matches!(err, Some(d) if d.code == "inventory_unknown_credential_scope"));

    // Negative: non-canonical GC root prefix must fail closed.
    let mut bad_gc_root = valid;
    if let Some(gc) = bad_gc_root.gc_root_prefixes.first_mut() {
        gc.prefix = "/var/www/../buildbot".to_string();
    }
    let err = bad_gc_root.validate().err();
    assert!(matches!(err, Some(d) if d.code == "non_canonical_path"));

    Ok(())
}

// ============================================================================
// Shadow parity tests (r[kiln.ci.shadow.parity])
// ============================================================================

#[test]
fn shadow_parity_passes_full_matrix_ignoring_finish_order_and_log_text() -> CoreResult<()> {
    let qualification = qualify_full_shadow_matrix()?;
    assert_eq!(qualification.report_count(), 6);
    assert_eq!(qualification.drills_verified(), 4);
    assert_eq!(qualification.batch_receipt_blake3().len(), BLAKE3_HEX_BYTES);
    Ok(())
}

#[test]
fn shadow_parity_fails_closed_on_missing_attr_aggregate_mismatch_or_shadow_side_effect()
-> CoreResult<()> {
    let comparator = ShadowParityComparator::new(onix_core_shadow_policy())?;

    // 1. Missing attribute in shadow => fail closed.
    let (legacy, mut shadow_missing) = make_pair(
        RunCategory::PullRequest,
        "rev-neg-1",
        AggregateGateDecision::Green,
        vec![
            attr(
                "checks.x86_64-linux.a",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                1,
                "ok",
            ),
            attr(
                "checks.x86_64-linux.b",
                "x86_64-linux",
                AttrOutcomeKind::Passed,
                Vec::new(),
                2,
                "ok",
            ),
        ],
        vec![attr(
            "checks.x86_64-linux.a",
            "x86_64-linux",
            AttrOutcomeKind::Passed,
            Vec::new(),
            1,
            "ok",
        )],
        Vec::new(),
        Vec::new(),
    );
    let report = comparator.compare_run(&legacy, &shadow_missing, &[])?;
    assert!(!report.passed);
    assert_eq!(report.unexplained_count, 1);
    assert!(matches!(
        report.divergences.first().map(|d| &d.kind),
        Some(ParityDivergenceKind::MissingInShadow { attr_path, .. })
            if attr_path == "checks.x86_64-linux.b"
    ));
    assert!(comparator.verify_run_parity(&legacy, &shadow_missing, &[]).is_err());

    // 2. Aggregate green/red mismatch => fail closed.
    shadow_missing.attributes.push(attr(
        "checks.x86_64-linux.b",
        "x86_64-linux",
        AttrOutcomeKind::Passed,
        Vec::new(),
        2,
        "ok",
    ));
    shadow_missing.aggregate_decision = AggregateGateDecision::Red;
    let err = comparator
        .verify_run_parity(&legacy, &shadow_missing, &[])
        .err();
    assert!(matches!(err, Some(d) if d.code == "shadow_unexplained_divergence"));

    // 3. Shadow side-effect attempt (binary cache write) => HARD FAIL CLOSED even with explanation.
    shadow_missing.aggregate_decision = AggregateGateDecision::Green;
    shadow_missing
        .side_effect_attempts
        .push(ShadowSideEffectAttempt {
            kind: ShadowSideEffectKind::BinaryCacheWrite {
                endpoint: "http://100.100.103.95:39400".to_string(),
            },
            detail: "attempted upload during shadow mode".to_string(),
        });
    let err = comparator.compare_run(&legacy, &shadow_missing, &[]).err();
    assert!(matches!(err, Some(d) if d.code == "shadow_side_effect_cache_write"));

    // 4. Shadow side-effect attempt (production effect) => HARD FAIL CLOSED.
    shadow_missing.side_effect_attempts = vec![ShadowSideEffectAttempt {
        kind: ShadowSideEffectKind::ProductionEffectExecution {
            effect_name: "flake-update".to_string(),
        },
        detail: "attempted effect execution".to_string(),
    }];
    let err = comparator.compare_run(&legacy, &shadow_missing, &[]).err();
    assert!(matches!(err, Some(d) if d.code == "shadow_side_effect_production_effect"));

    // 5. Shadow side-effect attempt (non-shadow GC root mutation) => HARD FAIL CLOSED.
    shadow_missing.side_effect_attempts = vec![ShadowSideEffectAttempt {
        kind: ShadowSideEffectKind::NonShadowGcRootMutation {
            path: "/var/www/buildbot/nix-outputs/onix-core".to_string(),
        },
        detail: "attempted legacy root write".to_string(),
    }];
    let err = comparator.compare_run(&legacy, &shadow_missing, &[]).err();
    assert!(matches!(err, Some(d) if d.code == "shadow_side_effect_gc_root"));

    // 6. Revision mismatch => HARD FAIL CLOSED.
    shadow_missing.side_effect_attempts.clear();
    shadow_missing.revision_id = "rev-different".to_string();
    let err = comparator.compare_run(&legacy, &shadow_missing, &[]).err();
    assert!(matches!(err, Some(d) if d.code == "parity_revision_mismatch"));

    Ok(())
}

#[test]
fn shadow_parity_accepts_documented_intentional_bug_fix_and_rejects_missing_drills()
-> CoreResult<()> {
    let comparator = ShadowParityComparator::new(onix_core_shadow_policy())?;
    let (legacy, shadow) = make_pair(
        RunCategory::Failed,
        "rev-eval-bugfix",
        AggregateGateDecision::Red,
        vec![attr(
            "checks.x86_64-linux.strict-eval",
            "x86_64-linux",
            AttrOutcomeKind::Skipped,
            Vec::new(),
            1,
            "buildbot ignored eval failure",
        )],
        vec![attr(
            "checks.x86_64-linux.strict-eval",
            "x86_64-linux",
            AttrOutcomeKind::EvalError,
            Vec::new(),
            1,
            "kiln fail-closed eval error",
        )],
        Vec::new(),
        Vec::new(),
    );

    // Without explanation: fails closed.
    assert!(comparator.verify_run_parity(&legacy, &shadow, &[]).is_err());

    // With explicit documented rationale: passes.
    let explained = vec![ExplainedDivergence {
        repository: "onixcomputer/onix-core".to_string(),
        revision_id: "rev-eval-bugfix".to_string(),
        attr_key: Some((
            "checks.x86_64-linux.strict-eval".to_string(),
            "x86_64-linux".to_string(),
        )),
        divergence_code: "attribute_outcome_mismatch".to_string(),
        rationale: "Intentional bug fix: Buildbot silently skipped broken eval attribute while Kiln fails closed."
            .to_string(),
    }];
    let report = comparator.verify_run_parity(&legacy, &shadow, &explained)?;
    assert!(report.passed);
    assert_eq!(report.unexplained_count, 0);
    assert_eq!(report.divergences.len(), 1);

    // Missing required categories or drills cannot mint ShadowParityQualification.
    let mut incomplete_drills = passing_drills();
    incomplete_drills.pop();
    let err = comparator
        .qualify_batch(&[(&legacy, &shadow)], &explained, &incomplete_drills)
        .err();
    assert!(matches!(err, Some(d) if d.code == "shadow_missing_required_category"));

    Ok(())
}

// ============================================================================
// Single-writer cutover & rollback tests (r[kiln.ci.cutover.single_writer])
// ============================================================================

#[test]
fn cutover_state_machine_enforces_single_writer_and_add_then_remove_and_rollback()
-> CoreResult<()> {
    let qualification = qualify_full_shadow_matrix()?;
    let config = CutoverConfig {
        repository: "onixcomputer/onix-core".to_string(),
        legacy_context: DEFAULT_LEGACY_CONTEXT.to_string(),
        kiln_context: DEFAULT_CUTOVER_CONTEXT.to_string(),
        legacy_writer_scopes: vec![
            "nix-signing-key:aspen1".to_string(),
            "onix-effects-secrets".to_string(),
        ],
    };

    let mut machine = SingleWriterCutoverMachine::start(config, &qualification)?;
    assert_eq!(machine.phase(), CutoverPhase::ShadowQualified);
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::LegacyOnly);
    assert!(machine.required_contexts().contains(DEFAULT_LEGACY_CONTEXT));
    assert!(!machine.required_contexts().contains(DEFAULT_CUTOVER_CONTEXT));

    // Negative: cannot grant Kiln write authority before legacy drain + revoke.
    let err = machine
        .apply(CutoverEvent::GrantKilnWriteAuthority {
            kiln_writer_scopes: vec!["kiln:cache-sign".to_string(), "kiln:effects".to_string()],
            host_deploy: onix_deploy_main("aspen1"),
            smoke_checks_passed: true,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "dual_writer_forbidden"));
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::LegacyOnly);

    // Negative: cannot remove buildbot/nix-build before adding & verifying kiln/ci.
    let err = machine.apply(CutoverEvent::RemoveLegacyRequiredCheck).err();
    assert!(matches!(err, Some(d) if d.code == "add_then_remove_violation"));

    // Step 1: Add kiln/ci alongside buildbot/nix-build.
    machine.apply(CutoverEvent::AddKilnRequiredCheck)?;
    assert_eq!(machine.phase(), CutoverPhase::DualCheckGating);
    assert!(machine.required_contexts().contains(DEFAULT_LEGACY_CONTEXT));
    assert!(machine.required_contexts().contains(DEFAULT_CUTOVER_CONTEXT));

    // Negative: still cannot remove legacy check before kiln/ci is verified green.
    let err = machine.apply(CutoverEvent::RemoveLegacyRequiredCheck).err();
    assert!(matches!(err, Some(d) if d.code == "add_then_remove_violation"));

    // Negative: cannot drain legacy before kiln/ci green cycle is verified.
    let err = machine
        .apply(CutoverEvent::DrainLegacyInFlight {
            active_legacy_builds: 0,
            active_legacy_effects: 0,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "kiln_not_verified_green"));

    // Step 2: Record live PR + Merge Train green cycle.
    machine.apply(CutoverEvent::RecordKilnGreenCycle {
        revision_id: "rev-cutover-green-1".to_string(),
        merge_train_verified: true,
    })?;
    assert!(machine.kiln_check_verified_green());

    // Negative: drain rejects non-zero in-flight legacy work.
    let err = machine
        .apply(CutoverEvent::DrainLegacyInFlight {
            active_legacy_builds: 2,
            active_legacy_effects: 0,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "legacy_work_still_inflight"));

    // Step 3: Drain legacy in-flight builds and effects to zero.
    machine.apply(CutoverEvent::DrainLegacyInFlight {
        active_legacy_builds: 0,
        active_legacy_effects: 0,
    })?;
    assert_eq!(machine.phase(), CutoverPhase::LegacyDrained);
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::LegacyOnly);

    // Negative: STILL cannot grant Kiln authority until legacy credentials are revoked!
    let err = machine
        .apply(CutoverEvent::GrantKilnWriteAuthority {
            kiln_writer_scopes: vec!["kiln:cache-sign".to_string()],
            host_deploy: onix_deploy_main("aspen1"),
            smoke_checks_passed: true,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "dual_writer_forbidden"));

    // Negative: partial revocation is rejected.
    let err = machine
        .apply(CutoverEvent::RevokeLegacyCredentials {
            revoked_scopes: vec!["nix-signing-key:aspen1".to_string()],
            revocation_receipt_blake3: digest('c'),
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "incomplete_legacy_revocation"));

    // Step 4: Revoke ALL legacy writer credentials -> quiesced barrier (zero active writers).
    machine.apply(CutoverEvent::RevokeLegacyCredentials {
        revoked_scopes: vec![
            "nix-signing-key:aspen1".to_string(),
            "onix-effects-secrets".to_string(),
        ],
        revocation_receipt_blake3: digest('c'),
    })?;
    assert_eq!(machine.phase(), CutoverPhase::AuthorityQuiesced);
    assert_eq!(
        machine.writer_authority(),
        ActiveWriterAuthority::NoneDrainingOrRevoked
    );

    // Negative: ad-hoc switch-to-configuration or non-main deploy rejected.
    let err = machine
        .apply(CutoverEvent::GrantKilnWriteAuthority {
            kiln_writer_scopes: vec!["kiln:cache-sign".to_string(), "kiln:effects".to_string()],
            host_deploy: HostDeployMethod::AdHocSwitchToConfiguration {
                host: "aspen1".to_string(),
                branch: "feature/cutover".to_string(),
            },
            smoke_checks_passed: true,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "adhoc_switch_forbidden"));

    let err = machine
        .apply(CutoverEvent::GrantKilnWriteAuthority {
            kiln_writer_scopes: vec!["kiln:cache-sign".to_string(), "kiln:effects".to_string()],
            host_deploy: HostDeployMethod::OnixDeployFromMain {
                host: "aspen1".to_string(),
                branch: "wip/cutover".to_string(),
                main_revision: "rev-wip".to_string(),
                prev_gen_rollback_armed: true,
            },
            smoke_checks_passed: true,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "deploy_branch_not_main"));

    // Step 5: Grant exclusive Kiln write/effect authority via onix-deploy from main.
    machine.apply(CutoverEvent::GrantKilnWriteAuthority {
        kiln_writer_scopes: vec!["kiln:cache-sign".to_string(), "kiln:effects".to_string()],
        host_deploy: onix_deploy_main("aspen1"),
        smoke_checks_passed: true,
    })?;
    assert_eq!(machine.phase(), CutoverPhase::KilnAuthoritative);
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::KilnOnly);

    // Step 6: Remove buildbot/nix-build now that kiln/ci is verified green and authoritative.
    machine.apply(CutoverEvent::RemoveLegacyRequiredCheck)?;
    assert_eq!(machine.phase(), CutoverPhase::CutoverComplete);
    assert!(!machine.required_contexts().contains(DEFAULT_LEGACY_CONTEXT));
    assert!(machine.required_contexts().contains(DEFAULT_CUTOVER_CONTEXT));

    // === Single-writer rollback verification ===

    // Negative: cannot restore legacy writer authority while KilnOnly is still active!
    let err = machine
        .apply(CutoverEvent::RollbackRestoreLegacyAuthority {
            restored_legacy_scopes: vec![
                "nix-signing-key:aspen1".to_string(),
                "onix-effects-secrets".to_string(),
            ],
            host_deploy: onix_deploy_main("aspen1"),
            smoke_checks_passed: true,
        })
        .err();
    assert!(matches!(err, Some(d) if d.code == "dual_writer_rollback_forbidden"));
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::KilnOnly);

    // Rollback Step 1: Re-add buildbot/nix-build alongside kiln/ci (add-then-remove in reverse).
    machine.apply(CutoverEvent::RollbackRestoreLegacyCheck)?;
    assert!(machine.required_contexts().contains(DEFAULT_LEGACY_CONTEXT));
    assert!(machine.required_contexts().contains(DEFAULT_CUTOVER_CONTEXT));

    // Rollback Step 2: Drain and revoke Kiln writer authority -> quiesced barrier.
    machine.apply(CutoverEvent::RollbackDrainAndRevokeKiln {
        active_kiln_builds: 0,
        active_kiln_effects: 0,
        revoked_kiln_scopes: vec!["kiln:cache-sign".to_string(), "kiln:effects".to_string()],
        revocation_receipt_blake3: digest('d'),
    })?;
    assert_eq!(machine.phase(), CutoverPhase::RollbackQuiesced);
    assert_eq!(
        machine.writer_authority(),
        ActiveWriterAuthority::NoneDrainingOrRevoked
    );

    // Rollback Step 3: Restore legacy authority via onix-deploy from main.
    machine.apply(CutoverEvent::RollbackRestoreLegacyAuthority {
        restored_legacy_scopes: vec![
            "nix-signing-key:aspen1".to_string(),
            "onix-effects-secrets".to_string(),
        ],
        host_deploy: onix_deploy_main("aspen1"),
        smoke_checks_passed: true,
    })?;
    assert_eq!(machine.phase(), CutoverPhase::RolledBackToLegacy);
    assert_eq!(machine.writer_authority(), ActiveWriterAuthority::LegacyOnly);

    // Rollback Step 4: Remove kiln/ci once legacy check + authority are restored.
    machine.apply(CutoverEvent::RollbackRemoveKilnRequiredCheck)?;
    assert!(machine.required_contexts().contains(DEFAULT_LEGACY_CONTEXT));
    assert!(!machine.required_contexts().contains(DEFAULT_CUTOVER_CONTEXT));
    assert_eq!(machine.state_receipt_blake3().len(), BLAKE3_HEX_BYTES);

    Ok(())
}

// ============================================================================
// Legacy CI retirement verifier tests (r[kiln.ci.retire.clean])
// ============================================================================

#[test]
fn retirement_verifier_authorizes_clean_plan_and_post_retirement_smoke() -> CoreResult<()> {
    let plan = valid_retirement_plan();
    let auth = RetirementVerifier::verify_plan(&plan)?;
    assert_eq!(auth.verified_repositories(), 2);
    assert_eq!(auth.verified_replacement_roots(), 2);
    assert_eq!(auth.authorized_actions(), plan.planned_actions.len());
    assert_eq!(auth.receipt_blake3().len(), BLAKE3_HEX_BYTES);

    let smoke = PostRetirementSmokeCheck {
        nix_daemon_healthy: true,
        remote_builders_healthy: true,
        kiln_adapter_nix_healthy: true,
        pr_run_passed: true,
        nightly_run_passed: true,
        remaining_legacy_units: Vec::new(),
        remaining_legacy_processes: Vec::new(),
    };
    let smoke_receipt = RetirementVerifier::verify_post_retirement_smoke(&auth, &smoke)?;
    assert_eq!(smoke_receipt.len(), BLAKE3_HEX_BYTES);
    Ok(())
}

#[test]
fn retirement_verifier_rejects_unverified_roots_or_removing_nix_infrastructure() -> CoreResult<()> {
    // 1. Unverified replacement Kiln GC root => REJECTED before deleting legacy roots.
    let mut unverified_root = valid_retirement_plan();
    if let Some(root) = unverified_root.replacement_roots.first_mut() {
        root.resolved_in_store = false;
    }
    let err = RetirementVerifier::verify_plan(&unverified_root).err();
    assert!(matches!(err, Some(d) if d.code == "unverified_replacement_gc_root"));

    // 2. Missing historical archive receipt for a cut-over repo => REJECTED.
    let mut missing_archive = valid_retirement_plan();
    missing_archive.archive_receipts.pop();
    let err = RetirementVerifier::verify_plan(&missing_archive).err();
    assert!(matches!(err, Some(d) if d.code == "missing_historical_archive_receipt"));

    // 3. Rollback window not yet elapsed => REJECTED.
    let mut early_retire = valid_retirement_plan();
    early_retire.rollback_window_elapsed = false;
    let err = RetirementVerifier::verify_plan(&early_retire).err();
    assert!(matches!(err, Some(d) if d.code == "rollback_window_not_elapsed"));

    // 4. Attempting to remove nix-daemon => REJECTED.
    let mut remove_daemon = valid_retirement_plan();
    remove_daemon
        .planned_actions
        .push(RetirementActionKind::RemoveNixDaemon {
            host: "aspen1".to_string(),
        });
    let err = RetirementVerifier::verify_plan(&remove_daemon).err();
    assert!(matches!(err, Some(d) if d.code == "remove_nix_daemon_forbidden"));

    // 5. Attempting to disable nix-daemon.service via systemd unit action => REJECTED.
    let mut disable_daemon_unit = valid_retirement_plan();
    disable_daemon_unit
        .planned_actions
        .push(RetirementActionKind::DisableLegacySystemdUnit {
            host: "aspen1".to_string(),
            unit: "nix-daemon.service".to_string(),
        });
    let err = RetirementVerifier::verify_plan(&disable_daemon_unit).err();
    assert!(matches!(err, Some(d) if d.code == "protected_infrastructure_unit_forbidden"));

    // 6. Attempting to remove kiln-adapter-nix => REJECTED.
    let mut remove_adapter = valid_retirement_plan();
    remove_adapter
        .planned_actions
        .push(RetirementActionKind::RemoveKilnAdapterNix);
    let err = RetirementVerifier::verify_plan(&remove_adapter).err();
    assert!(matches!(err, Some(d) if d.code == "remove_kiln_adapter_nix_forbidden"));

    // 7. Attempting to remove remote builder config => REJECTED.
    let mut remove_builders = valid_retirement_plan();
    remove_builders
        .planned_actions
        .push(RetirementActionKind::RemoveRemoteBuilderConfig {
            host: "aspen1".to_string(),
        });
    let err = RetirementVerifier::verify_plan(&remove_builders).err();
    assert!(matches!(err, Some(d) if d.code == "remove_remote_builders_forbidden"));

    // 8. Attempting to unlink a Kiln GC root => REJECTED.
    let mut unlink_kiln = valid_retirement_plan();
    unlink_kiln
        .planned_actions
        .push(RetirementActionKind::UnlinkLegacyGcRoot {
            host: "aspen1".to_string(),
            path: "/nix/var/nix/gcroots/kiln/onix-core/main--machine-aspen1".to_string(),
        });
    let err = RetirementVerifier::verify_plan(&unlink_kiln).err();
    assert!(matches!(err, Some(d) if d.code == "cannot_unlink_kiln_root"));

    // 9. Post-retirement smoke fails if any legacy Buildbot unit remains.
    let auth = RetirementVerifier::verify_plan(&valid_retirement_plan())?;
    let dirty_smoke = PostRetirementSmokeCheck {
        nix_daemon_healthy: true,
        remote_builders_healthy: true,
        kiln_adapter_nix_healthy: true,
        pr_run_passed: true,
        nightly_run_passed: true,
        remaining_legacy_units: vec!["buildbot-worker.service".to_string()],
        remaining_legacy_processes: Vec::new(),
    };
    let err = RetirementVerifier::verify_post_retirement_smoke(&auth, &dirty_smoke).err();
    assert!(matches!(err, Some(d) if d.code == "legacy_units_still_present"));

    Ok(())
}
