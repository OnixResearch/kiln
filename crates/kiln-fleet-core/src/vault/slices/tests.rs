//! Unit tests for repository claim-unit classification, snapping, and handoff checks.

use alloc::string::ToString;

fn sample_manifest() -> super::ClaimUnitManifest {
    super::ClaimUnitManifest {
        schema_version: super::CLAIM_UNIT_SCHEMA_VERSION,
        units: alloc::vec![
            "crates/*".to_string(),
            "nix/*".to_string(),
            "checks/*".to_string(),
            "docs".to_string(),
            ".cairn/changes/*".to_string(),
        ],
        generated: alloc::vec![
            "Cargo.lock".to_string(),
            "flake.lock".to_string(),
            "*.generated.toml".to_string(),
        ],
        shared_append: alloc::vec![
            "Cargo.toml".to_string(),
            "flake.nix".to_string(),
            "crates/*/src/lib.rs".to_string(),
        ],
    }
}

fn agent(session: &str) -> crate::claims::FleetAgent {
    crate::claims::FleetAgent {
        tool: "omp".to_string(),
        host: "aspen3".to_string(),
        session: session.to_string(),
    }
}

fn grant(
    registry: &crate::claims::FleetClaimRegistry,
    scope_text: &str,
    holder: &crate::claims::FleetAgent,
    now_ms: u64,
) -> (crate::claims::FleetClaimRegistry, crate::claims::FleetClaim) {
    let parsed = crate::scope::parse_scope_text(scope_text).unwrap_or_else(|_| unreachable!());
    let cmd = crate::claims::ClaimCommand::Acquire {
        lease_ms: crate::claims::default_lease_for(&parsed),
        scope: parsed,
        holder: holder.clone(),
        purpose: "unit test".to_string(),
        attempt: None,
    };
    let ctx = crate::claims::ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    match crate::claims::decide(registry, cmd, &ctx) {
        Ok((next, crate::claims::ClaimOutcome::Granted(claim), _)) => (next, claim),
        other => unreachable!("{other:?}"),
    }
}

#[test]
fn glob_and_unit_patterns_match_expected_paths() {
    assert!(super::glob_matches_path(
        "crates/*",
        "crates/kiln-core/src/a.rs"
    ));
    assert!(super::glob_matches_path("nix/*", "nix/devshell.nix"));
    assert!(super::glob_matches_path(
        "*.generated.toml",
        "crates/a/foo.generated.toml"
    ));
    assert!(super::glob_matches_path(
        "*.generated.toml",
        "root.generated.toml"
    ));
    assert!(super::glob_matches_path(
        "crates/*/src/lib.rs",
        "crates/kiln-core/src/lib.rs"
    ));
    assert!(!super::glob_matches_path(
        "crates/*/src/lib.rs",
        "crates/kiln-core/src/main.rs"
    ));
    assert!(super::glob_matches_path("docs", "docs/arch/overview.md"));
    assert!(!super::glob_matches_path("docs", "docs-other/a.md"));
    assert!(!super::glob_matches_path("a*b", "a/mid/b"));
    assert!(!super::glob_matches_path("foo?bar", "foo/bar"));
    assert!(!super::glob_matches_path("crates*rs", "crates/kiln/lib.rs"));
    assert!(super::glob_matches_path("a*b", "dir/a_mid_b"));
    assert_eq!(
        super::match_unit_pattern(".cairn/changes/*", ".cairn/changes/narrow/tasks.md").as_deref(),
        Some(".cairn/changes/narrow")
    );
    assert_eq!(super::match_unit_pattern("crates/*", "crates"), None);
}

#[test]
fn classify_path_applies_manifest_precedence_and_defaults() {
    let manifest = sample_manifest();
    assert_eq!(
        super::classify_path(Some(&manifest), "Cargo.lock"),
        super::PathClaimClass::Generated
    );
    assert_eq!(
        super::classify_path(Some(&manifest), "crates/kiln-core/api.generated.toml"),
        super::PathClaimClass::Generated
    );
    assert_eq!(
        super::classify_path(Some(&manifest), "./Cargo.toml"),
        super::PathClaimClass::SharedAppend
    );
    assert_eq!(
        super::classify_path(Some(&manifest), "crates/kiln-core/src/lib.rs"),
        super::PathClaimClass::SharedAppend
    );
    assert_eq!(
        super::classify_path(Some(&manifest), "crates/kiln-core/src/engine.rs"),
        super::PathClaimClass::ExclusiveUnit("crates/kiln-core".to_string())
    );
    assert_eq!(
        super::classify_path(Some(&manifest), "docs/design/narrow.md"),
        super::PathClaimClass::ExclusiveUnit("docs".to_string())
    );
    assert_eq!(
        super::classify_path(None, "packages/web/index.ts"),
        super::PathClaimClass::ExclusiveUnit("packages/web".to_string())
    );
    assert_eq!(
        super::classify_path(None, "modules/swarm-news/RULE.md"),
        super::PathClaimClass::ExclusiveUnit("modules/swarm-news".to_string())
    );
    assert_eq!(
        super::classify_path(None, "runtime/worker/init.sh"),
        super::PathClaimClass::ExclusiveUnit("runtime/worker".to_string())
    );
    assert_eq!(
        super::classify_path(None, "scripts/check.sh"),
        super::PathClaimClass::ExclusiveUnit("scripts".to_string())
    );
    assert_eq!(
        super::classify_path(None, "README.md"),
        super::PathClaimClass::ExclusiveUnit("README.md".to_string())
    );
}

#[test]
fn snap_paths_to_units_deduplicates_and_rejects_bad_repo() {
    let manifest = sample_manifest();
    let files = [
        "crates/kiln-core/src/a.rs",
        "crates/kiln-core/src/b.rs",
        "crates/kiln-core/src/lib.rs",
        "Cargo.lock",
        "docs/guide.md",
    ];
    let snapped = super::snap_paths_to_units(Some(&manifest), "OnixResearch/kiln", &files)
        .unwrap_or_else(|_| unreachable!());
    let expected_scopes = alloc::vec![
        crate::scope::parse_scope_text("onixresearch/kiln crates/kiln-core")
            .unwrap_or_else(|_| unreachable!()),
        crate::scope::parse_scope_text("onixresearch/kiln docs").unwrap_or_else(|_| unreachable!()),
    ];
    assert_eq!(snapped.exclusive_scopes, expected_scopes);
    assert_eq!(
        snapped.shared_paths,
        alloc::vec!["crates/kiln-core/src/lib.rs".to_string()]
    );
    assert_eq!(
        snapped.generated_paths,
        alloc::vec!["Cargo.lock".to_string()]
    );
    assert!(super::snap_paths_to_units(Some(&manifest), "bad repo", &files).is_err());
}

#[test]
fn check_handoff_files_decides_covered_auto_widen_and_enqueue_after() {
    let now = 1_800_000_000_000;
    let manifest = sample_manifest();
    let mine = agent("s-mine");
    let other = agent("s-other");
    let (reg, _) = grant(
        &crate::claims::FleetClaimRegistry::default(),
        "OnixResearch/kiln crates/kiln-core",
        &mine,
        now,
    );
    let (reg, other_claim) = grant(&reg, "OnixResearch/kiln crates/kiln-fleet", &other, now);

    let covered = super::check_handoff_files(
        &reg,
        &mine,
        &super::HandoffCheckInput {
            manifest: Some(&manifest),
            repo: "OnixResearch/kiln",
            files: &["crates/kiln-core/src/a.rs", "Cargo.lock", "Cargo.toml"],
            now_ms: now,
        },
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(covered, super::HandoffScopeDecision::Covered);

    let widen = super::check_handoff_files(
        &reg,
        &mine,
        &super::HandoffCheckInput {
            manifest: Some(&manifest),
            repo: "OnixResearch/kiln",
            files: &["crates/kiln-core/src/a.rs", "docs/notes.md"],
            now_ms: now,
        },
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        widen,
        super::HandoffScopeDecision::AutoWiden(alloc::vec![
            crate::scope::parse_scope_text("onixresearch/kiln docs")
                .unwrap_or_else(|_| unreachable!()),
        ])
    );

    let blocked = super::check_handoff_files(
        &reg,
        &mine,
        &super::HandoffCheckInput {
            manifest: Some(&manifest),
            repo: "OnixResearch/kiln",
            files: &["crates/kiln-fleet/src/main.rs"],
            now_ms: now,
        },
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        blocked,
        super::HandoffScopeDecision::EnqueueAfter {
            blocking_fence: other_claim.fence,
            scopes: alloc::vec![
                crate::scope::parse_scope_text("onixresearch/kiln crates/kiln-fleet")
                    .unwrap_or_else(|_| unreachable!()),
            ],
        }
    );
}
