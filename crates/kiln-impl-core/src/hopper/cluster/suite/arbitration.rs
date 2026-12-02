//! Overlap deferral, containment, release, and staleness tests.

use alloc::string::ToString;

fn claim_article(subject: &str) -> super::super::ArticleView {
    super::super::ArticleView {
        message_id: "<claim@aspen3>".to_string(),
        from: "omp on aspen3 <aspen3@swarm.local>".to_string(),
        subject: subject.to_string(),
        date_unix_ms: 1_000_000,
        references: alloc::vec![],
    }
}

#[test]
// r[verify kiln.implementation.swarm.overlap.scenario.defer]
fn another_authors_open_claim_defers() {
    let articles = alloc::vec![super::super::ArticleView {
        message_id: "<claim@aspen1>".to_string(),
        from: "omp on aspen3 <aspen3@swarm.local>".to_string(),
        subject: "CLAIM OnixResearch/kiln crates/kiln-core".to_string(),
        date_unix_ms: 1_000_000,
        references: alloc::vec![],
    }];
    let target = super::wire::scope();
    assert_eq!(
        super::super::evaluate_overlap(
            &articles,
            "kiln <kiln-aspen1@swarm.local>",
            &target,
            1_000_500
        ),
        super::super::OverlapDecision::Deferred {
            message_id: "<claim@aspen1>".to_string(),
            author: "omp on aspen3 <aspen3@swarm.local>".to_string(),
            age_ms: 500,
        }
    );
    assert_eq!(
        super::super::evaluate_overlap(&articles, "kiln <aspen3@swarm.local>", &target, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
    let other_scope = super::super::ClaimScope {
        repository: "OnixResearch/kiln".to_string(),
        scope: "docs".to_string(),
    };
    assert_eq!(
        super::super::evaluate_overlap(
            &articles,
            "kiln <kiln-aspen1@swarm.local>",
            &other_scope,
            1_000_500
        ),
        super::super::OverlapDecision::Allowed
    );
}

#[test]
// r[verify kiln.implementation.swarm.overlap] r[verify kiln.implementation.swarm.overlap.scenario.defer]
fn containing_scopes_defer_and_disjoint_scopes_do_not() {
    let author = "kiln <kiln-aspen1@swarm.local>";
    let target = super::wire::scope();
    for subject in [
        "CLAIM OnixResearch/kiln crates",
        "CLAIM OnixResearch/kiln .",
        "CLAIM onixresearch/KILN crates/kiln-core",
        "CLAIM OnixResearch/kiln crates/kiln-core/src",
    ] {
        assert_eq!(
            super::super::evaluate_overlap(&[claim_article(subject)], author, &target, 1_000_500),
            super::super::OverlapDecision::Deferred {
                message_id: "<claim@aspen3>".to_string(),
                author: "omp on aspen3 <aspen3@swarm.local>".to_string(),
                age_ms: 500,
            },
            "{subject}"
        );
    }
    for subject in [
        "CLAIM OnixResearch/kiln crates/kiln-corex",
        "CLAIM OnixResearch/kiln docs",
        "CLAIM OnixResearch/other crates/kiln-core",
        "CLAIM aspen3 system",
    ] {
        assert_eq!(
            super::super::evaluate_overlap(&[claim_article(subject)], author, &target, 1_000_500),
            super::super::OverlapDecision::Allowed,
            "{subject}"
        );
    }
    let legacy = super::super::ClaimScope {
        repository: "OnixResearch/kiln".to_string(),
        scope: "crates kiln-core".to_string(),
    };
    let legacy_claim = claim_article("CLAIM OnixResearch/kiln crates kiln-core");
    assert!(matches!(
        super::super::evaluate_overlap(
            core::slice::from_ref(&legacy_claim),
            author,
            &legacy,
            1_000_500
        ),
        super::super::OverlapDecision::Deferred { .. }
    ));
    assert_eq!(
        super::super::evaluate_overlap(&[legacy_claim], author, &target, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
    let parent_of_legacy = claim_article("CLAIM OnixResearch/kiln crates");
    assert_eq!(
        super::super::evaluate_overlap(&[parent_of_legacy], author, &legacy, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
}

#[test]
// r[verify kiln.implementation.swarm.overlap.scenario.release]
fn released_and_stale_containing_claims_do_not_defer() {
    let author = "kiln <kiln-aspen1@swarm.local>";
    let target = super::wire::scope();
    let claim = claim_article("CLAIM OnixResearch/kiln crates");
    let mut release = claim_article("RELEASE OnixResearch/kiln crates");
    release.message_id = "<release@aspen3>".to_string();
    release.references = alloc::vec!["<claim@aspen3>".to_string()];
    assert_eq!(
        super::super::evaluate_overlap(&[claim.clone(), release], author, &target, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
    assert_eq!(
        super::super::evaluate_overlap(
            core::slice::from_ref(&claim),
            author,
            &target,
            1_000_000 + super::super::STALE_CLAIM_MS + 1
        ),
        super::super::OverlapDecision::Allowed
    );
    assert_eq!(
        super::super::evaluate_overlap(&[claim], "kiln <aspen3@swarm.local>", &target, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
}

#[test]
// r[verify kiln.implementation.swarm.overlap.scenario.release]
fn released_and_stale_claims_do_not_defer() {
    let claim = super::super::ArticleView {
        message_id: "<claim@aspen1>".to_string(),
        from: "omp on aspen3 <aspen3@swarm.local>".to_string(),
        subject: "CLAIM OnixResearch/kiln crates/kiln-core".to_string(),
        date_unix_ms: 1_000_000,
        references: alloc::vec![],
    };
    let release = super::super::ArticleView {
        message_id: "<release@aspen1>".to_string(),
        from: "omp on aspen3 <aspen3@swarm.local>".to_string(),
        subject: "RELEASE OnixResearch/kiln crates/kiln-core".to_string(),
        date_unix_ms: 1_001_000,
        references: alloc::vec!["<claim@aspen1>".to_string()],
    };
    let author = "kiln <kiln-aspen1@swarm.local>";
    let target = super::wire::scope();
    assert_eq!(
        super::super::evaluate_overlap(&[claim.clone(), release], author, &target, 1_002_000),
        super::super::OverlapDecision::Allowed
    );
    assert_eq!(
        super::super::evaluate_overlap(
            core::slice::from_ref(&claim),
            author,
            &target,
            1_000_000 + super::super::STALE_CLAIM_MS + 1
        ),
        super::super::OverlapDecision::Allowed
    );
    let mut body_only = claim;
    body_only.subject = "LAUNCH something".to_string();
    assert_eq!(
        super::super::evaluate_overlap(&[body_only], author, &target, 1_000_500),
        super::super::OverlapDecision::Allowed
    );
}
