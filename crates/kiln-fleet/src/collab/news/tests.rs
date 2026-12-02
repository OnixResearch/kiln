//! Unit tests for swarm article matching and mirror status reconciliation.

const NOW: u64 = 1_795_042_860_000;
const RECENT: &str = "Wed, 18 Nov 2026 23:00:59 +0000";

fn article(
    id: &str,
    from: &str,
    subject: &str,
    date: &str,
    references: &str,
) -> kiln_adapter_swarm::Article {
    kiln_adapter_swarm::Article {
        number: 1,
        message_id: id.to_owned(),
        from: from.to_owned(),
        subject: subject.to_owned(),
        date: date.to_owned(),
        references: references.to_owned(),
        body: String::new(),
    }
}

fn observed_article(id: &str, from: &str, minute: &str, fence: u64) -> kiln_adapter_swarm::Article {
    kiln_adapter_swarm::Article {
        number: 1,
        message_id: id.to_owned(),
        from: from.to_owned(),
        subject: "CLAIM onixresearch/kiln docs".to_owned(),
        date: format!("Wed, 18 Nov 2026 {minute}:00 +0000"),
        references: String::new(),
        body: format!(
            "Claiming onixresearch/kiln docs through the Kiln fleet.\npurpose: docs\nholder: omp on aspen3\nfence: {fence}\n"
        ),
    }
}

fn acquire_unknown_claim(
    now_ms: u64,
) -> Result<
    (
        kiln_fleet_core::FleetClaimRegistry,
        kiln_fleet_core::FleetClaim,
    ),
    String,
> {
    let scope = kiln_fleet_core::parse_scope("OnixResearch/kiln", "docs")
        .map_err(|err| format!("{err:?}"))?;
    let holder = kiln_fleet_core::FleetAgent {
        tool: "omp".into(),
        host: "aspen3".into(),
        session: "s1".into(),
    };
    let context = kiln_fleet_core::ClaimContext {
        now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let (registry, outcome, _) = kiln_fleet_core::decide(
        &kiln_fleet_core::FleetClaimRegistry::default(),
        kiln_fleet_core::ClaimCommand::Acquire {
            scope,
            holder,
            purpose: "docs".into(),
            lease_ms: 60_000,
            attempt: None,
        },
        &context,
    )
    .map_err(|err| format!("{err:?}"))?;
    let kiln_fleet_core::ClaimOutcome::Granted(claim) = outcome else {
        return Err("expected granted claim outcome".to_owned());
    };
    let (registry, _, _) = kiln_fleet_core::decide(
        &registry,
        kiln_fleet_core::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: kiln_fleet_core::MirrorStatus::Unknown,
        },
        &context,
    )
    .map_err(|err| format!("{err:?}"))?;
    Ok((registry, claim))
}

#[test]
// r[verify kiln.fleet.claims.scenario.conflict]
fn foreign_claims_are_open_recent_and_not_ours() {
    let articles = [
        article(
            "<a@x>",
            "omp <aspen3@swarm.local>",
            "CLAIM aspen3 system",
            RECENT,
            "",
        ),
        article(
            "<b@x>",
            "kiln <kiln@swarm.local>",
            "CLAIM OnixResearch/kiln docs",
            RECENT,
            "",
        ),
        article(
            "<c@x>",
            "omp <aspen1@swarm.local>",
            "CLAIM OnixResearch/kiln crates",
            RECENT,
            "",
        ),
        article(
            "<d@x>",
            "omp <aspen1@swarm.local>",
            "RELEASE OnixResearch/kiln crates",
            RECENT,
            "<c@x>",
        ),
        article(
            "<e@x>",
            "omp <aspen1@swarm.local>",
            "CLAIM OnixResearch/old x",
            "Tue, 17 Nov 2026 22:59:59 +0000",
            "",
        ),
        article("<f@x>", "omp <aspen1@swarm.local>", "hello", RECENT, ""),
    ];
    let foreign = super::foreign_claims(&articles, "kiln@swarm.local", NOW);
    assert_eq!(foreign.len(), 1);
    assert_eq!(
        foreign.first().map(|claim| claim.message_id.as_str()),
        Some("<a@x>")
    );
}

#[test]
// r[verify kiln.fleet.mirror.scenario.articles]
fn unknown_posts_learn_their_id_from_our_newest_articles() -> Result<(), String> {
    let (registry, claim) = acquire_unknown_claim(NOW)?;
    let articles = [
        observed_article(
            "<other@x>",
            "omp <aspen3@swarm.local>",
            "23:01",
            claim.fence,
        ),
        observed_article("<old@x>", "kiln <kiln@swarm.local>", "22:55", claim.fence),
        observed_article(
            "<other-lease@x>",
            "kiln <kiln@swarm.local>",
            "23:00",
            claim.fence + 1,
        ),
        observed_article("<ours@x>", "kiln <kiln@swarm.local>", "23:01", claim.fence),
    ];
    let learned = super::learned_message_ids(&registry, &articles, "kiln@swarm.local");
    assert_eq!(
        learned,
        vec![(claim.identity, false, "<ours@x>".to_owned())]
    );
    let nonmatching = articles.get(..3).unwrap_or(&[]);
    assert!(super::learned_message_ids(&registry, nonmatching, "kiln@swarm.local").is_empty());
    assert_eq!(
        super::mirror_status(kiln_adapter_swarm::PostReceipt {
            outcome: kiln_adapter_swarm::PostOutcome::Unavailable,
            detail: None,
            message_id: None,
        }),
        None
    );
    assert_eq!(
        super::mirror_status(kiln_adapter_swarm::PostReceipt {
            outcome: kiln_adapter_swarm::PostOutcome::Unknown,
            detail: None,
            message_id: None,
        }),
        Some(kiln_fleet_core::MirrorStatus::Unknown)
    );
    assert_eq!(
        super::mirror_status(kiln_adapter_swarm::PostReceipt {
            outcome: kiln_adapter_swarm::PostOutcome::Accepted,
            detail: None,
            message_id: Some("<ack@x>".to_owned()),
        }),
        Some(kiln_fleet_core::MirrorStatus::Posted {
            message_id: Some("<ack@x>".to_owned())
        })
    );
    Ok(())
}

fn renew_and_bump_fence(
    registry: &kiln_fleet_core::FleetClaimRegistry,
    claim: &kiln_fleet_core::FleetClaim,
    renew_ctx: &kiln_fleet_core::ClaimContext<'_>,
) -> Result<(kiln_fleet_core::FleetClaimRegistry, u64), String> {
    let original_fence = claim.fence;
    let (mut registry, _, _) = kiln_fleet_core::decide(
        registry,
        kiln_fleet_core::ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: original_fence,
            lease_ms: 120_000,
        },
        renew_ctx,
    )
    .map_err(|err| format!("{err:?}"))?;
    let renewed_fence = original_fence + 1;
    let entry = registry
        .claims
        .get_mut(&claim.identity)
        .ok_or_else(|| "missing renewed claim".to_owned())?;
    entry.fence = renewed_fence;
    Ok((registry, renewed_fence))
}

#[test]
// r[verify kiln.fleet.mirror]
fn renewed_claim_with_bumped_fence_learns_original_claim_id_and_threads_release()
-> Result<(), String> {
    let (registry, claim) = acquire_unknown_claim(NOW)?;
    let original_fence = claim.fence;
    let renew_ctx = kiln_fleet_core::ClaimContext {
        now_ms: NOW + 1_000,
        attempts: &[],
        foreign: &[],
        coordinator: "britton-desktop",
    };
    let (registry, renewed_fence) = renew_and_bump_fence(&registry, &claim, &renew_ctx)?;

    let mut wrong_article = observed_article(
        "<wrong-fence@x>",
        "kiln <kiln@swarm.local>",
        "23:01",
        renewed_fence,
    );
    wrong_article.number = 1;
    let mut orig_article = observed_article(
        "<orig-claim@x>",
        "kiln <kiln@swarm.local>",
        "23:01",
        original_fence,
    );
    orig_article.number = 2;
    let articles = [wrong_article, orig_article];

    let learned = super::learned_message_ids(&registry, &articles, "kiln@swarm.local");
    assert_eq!(
        learned,
        vec![(claim.identity.clone(), false, "<orig-claim@x>".to_owned())]
    );
    let (registry, _, _) = kiln_fleet_core::decide(
        &registry,
        kiln_fleet_core::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: kiln_fleet_core::MirrorStatus::Posted {
                message_id: Some("<orig-claim@x>".to_owned()),
            },
        },
        &renew_ctx,
    )
    .map_err(|err| format!("{err:?}"))?;
    let release_ctx = kiln_fleet_core::ClaimContext {
        now_ms: NOW + 2_000,
        ..renew_ctx
    };
    let (_, _, effects) = kiln_fleet_core::decide(
        &registry,
        kiln_fleet_core::ClaimCommand::Release {
            identity: claim.identity,
            fence: renewed_fence,
            note: "done".to_owned(),
        },
        &release_ctx,
    )
    .map_err(|err| format!("{err:?}"))?;
    assert!(matches!(
        effects.as_slice(),
        [kiln_fleet_core::ClaimEffect::PostRelease { references: Some(reference), body, .. }]
            if reference == "<orig-claim@x>" && body.contains(&format!("fence: {renewed_fence}\n"))
    ));
    Ok(())
}
