use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;

use super::*;
use crate::parity_cutover::{ShadowCacheAccess, ShadowEffectsPolicy};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn binding() -> CandidateBinding {
    let hint = SourceHint::new(
        ForgeKind::GitHub,
        "onixresearch/kiln",
        SHA,
        Some("refs/heads/main"),
        None,
        "d-1",
    )
    .unwrap_or_else(|_| unreachable!());
    let admitted = AdmittedCandidate {
        forge: ForgeKind::GitHub,
        repository: RepositoryKey::parse("onixresearch/kiln").unwrap_or_else(|_| unreachable!()),
        revision: RevisionSha::parse(SHA).unwrap_or_else(|_| unreachable!()),
        candidate_id: "candidate-a".to_owned(),
        kind: ProjectedRevisionKind::DefaultBranch,
        generation: 1,
    };
    bind_hint(&hint, &[admitted]).unwrap_or_else(|_| unreachable!())
}

fn passing() -> Vec<AttributeRow> {
    vec![AttributeRow {
        attribute: "checks.x86_64-linux.test".to_owned(),
        status: AttributeStatus::Succeeded,
    }]
}

#[test]
fn production_mode_is_the_backward_compatible_default() {
    let default = aggregate_update(&binding(), &passing(), true, 1, "run-1")
        .unwrap_or_else(|_| unreachable!());
    let explicit = aggregate_update_in_mode(
        &binding(),
        &passing(),
        true,
        1,
        "run-1",
        AggregateMode::Production,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(default, explicit);
    assert_eq!(default.key.context.as_str(), "kiln/ci");
}

#[test]
fn shadow_mode_selects_the_isolated_commit_status_context() {
    let policy = ShadowIsolationPolicy::reviewed_default();
    let update = aggregate_update_in_mode(
        &binding(),
        &passing(),
        true,
        1,
        "run-1",
        AggregateMode::Shadow(&policy),
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(update.key.context.as_str(), "kiln/ci-shadow");
    assert!(update.key.context.is_shadow());
    assert_eq!(update.state, CommitState::Success);
    // One stable commit status, never a per-attribute check run.
    assert_eq!(update.channel(), DeliveryChannel::CommitStatus);
    let production = aggregate_update(&binding(), &passing(), true, 1, "run-1")
        .unwrap_or_else(|_| unreachable!());
    assert_ne!(update.key.identity(), production.key.identity());
}

#[test]
fn shadow_mode_rejects_unisolated_or_malformed_contexts() {
    let mut cases: Vec<(&str, ShadowIsolationPolicy)> = Vec::new();
    let mut collides_production = ShadowIsolationPolicy::reviewed_default();
    collides_production.shadow_context = "kiln/ci".to_owned();
    cases.push(("production collision", collides_production));
    let mut collides_legacy = ShadowIsolationPolicy::reviewed_default();
    collides_legacy.shadow_context = collides_legacy.legacy_context.clone();
    cases.push(("legacy collision", collides_legacy));
    let mut empty = ShadowIsolationPolicy::reviewed_default();
    empty.shadow_context = String::new();
    cases.push(("empty", empty));
    let mut padded = ShadowIsolationPolicy::reviewed_default();
    padded.shadow_context = " kiln/ci-shadow".to_owned();
    cases.push(("padded", padded));
    let mut renamed = ShadowIsolationPolicy::reviewed_default();
    renamed.shadow_context = "kiln/other-shadow".to_owned();
    cases.push(("non-reviewed name", renamed));
    let mut writable_cache = ShadowIsolationPolicy::reviewed_default();
    writable_cache.cache_access = ShadowCacheAccess::ReadWrite;
    cases.push(("cache write", writable_cache));
    let mut effects = ShadowIsolationPolicy::reviewed_default();
    effects.production_effects = ShadowEffectsPolicy::Enabled;
    cases.push(("production effects", effects));
    let mut overlapping_gc = ShadowIsolationPolicy::reviewed_default();
    overlapping_gc.shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln".to_string();
    cases.push(("gc overlap", overlapping_gc));
    let mut other_production = ShadowIsolationPolicy::reviewed_default();
    other_production.production_context = "kiln/prod".to_owned();
    cases.push(("non-aggregate production context", other_production));
    for (name, policy) in cases {
        let result = aggregate_update_in_mode(
            &binding(),
            &passing(),
            true,
            1,
            "run-1",
            AggregateMode::Shadow(&policy),
        );
        assert!(result.is_err(), "{name} must fail closed");
    }
    assert_eq!(
        StatusContext::shadow_aggregate(&ShadowIsolationPolicy::reviewed_default())
            .map(|context| context.as_str().to_owned()),
        Ok("kiln/ci-shadow".to_owned())
    );
}

#[test]
fn shadow_context_never_aliases_the_production_aggregate() {
    let shadow = StatusContext::parse("kiln/ci-shadow").unwrap_or_else(|_| unreachable!());
    assert_ne!(shadow, StatusContext::aggregate());
    assert!(!StatusContext::aggregate().is_shadow());
}
