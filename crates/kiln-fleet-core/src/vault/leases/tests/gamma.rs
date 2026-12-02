use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.mirror]
fn release_waits_for_the_durable_claim_id() {
    let holder = super::agent("omp", "aspen3", "s1");
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("aspen3 /var/lib/kiln", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    let (registry, _, effects) = super::super::decide(
        &registry,
        super::super::ClaimCommand::Release {
            identity: claim.identity.clone(),
            fence: claim.fence,
            note: alloc::string::String::new(),
        },
        &super::context(super::NOW + 5, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(effects.is_empty());
    assert!(matches!(
        super::super::pending_mirror_effects(&registry, super::COORDINATOR).as_deref(),
        Ok([super::super::ClaimEffect::PostClaim { .. }])
    ));

    let ctx = super::context(super::NOW + 6, &[], &[]);
    let (registry, _, _) = super::super::decide(
        &registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: super::super::MirrorStatus::Posted { message_id: None },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::pending_mirror_effects(&registry, super::COORDINATOR),
        Ok(alloc::vec::Vec::new())
    );
    let (registry, _, _) = super::super::decide(
        &registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity,
            release: false,
            status: super::super::MirrorStatus::Posted {
                message_id: Some("<recovered@kiln>".to_string()),
            },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let snapshot = serde_json::to_vec(&registry).unwrap_or_else(|_| unreachable!());
    let restored: super::super::FleetClaimRegistry =
        serde_json::from_slice(&snapshot).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        super::super::pending_mirror_effects(&restored, super::COORDINATOR).as_deref(),
        Ok([super::super::ClaimEffect::PostRelease { references: Some(parent), body, .. }])
            if parent == "<recovered@kiln>" && body.contains(super::super::DEFAULT_RELEASE_REASON)
    ));
}

#[test]
// r[verify kiln.fleet.mirror]
fn renewed_claim_preserves_initial_fence_and_threads_release_after_claim_id_arrives() {
    let holder = super::agent("omp", "aspen3", "s1");
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln crates/kiln-fleet", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    assert_eq!(claim.initial_fence, Some(claim.fence));
    let (mut registry, _, _) = super::super::decide(
        &registry,
        super::super::ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: claim.fence,
            lease_ms: super::super::MAX_CLAIM_LEASE_MS,
        },
        &super::context(super::NOW + 1_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    let updated_fence = claim.fence + 1;
    registry
        .claims
        .get_mut(&claim.identity)
        .unwrap_or_else(|| unreachable!())
        .fence = updated_fence;
    assert_eq!(
        registry
            .claims
            .get(&claim.identity)
            .map(super::super::FleetClaim::initial_fence),
        Some(claim.fence)
    );
    assert!(matches!(
        super::super::pending_mirror_effects(&registry, super::COORDINATOR).as_deref(),
        Ok([super::super::ClaimEffect::PostClaim { body, .. }])
            if body.contains(&alloc::format!("fence: {}\n", claim.fence))
    ));
    let (registry, _, _) = super::super::decide(
        &registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: super::super::MirrorStatus::Posted {
                message_id: Some("<renewed-claim@kiln>".to_string()),
            },
        },
        &super::context(super::NOW + 2_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    let (_, _, effects) = super::super::decide(
        &registry,
        super::super::ClaimCommand::Release {
            identity: claim.identity,
            fence: updated_fence,
            note: "done".to_string(),
        },
        &super::context(super::NOW + 3_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        effects.as_slice(),
        [super::super::ClaimEffect::PostRelease { references: Some(parent), body, .. }]
            if parent == "<renewed-claim@kiln>" && body.contains(&alloc::format!("fence: {updated_fence}\n"))
    ));
}

#[test]
// r[verify kiln.fleet.claims]
fn identities_are_deterministic_and_registry_round_trips() {
    let holder = super::agent("omp", "aspen3", "s1");
    let docs = super::scope("OnixResearch/kiln docs");
    let first = super::super::claim_identity(&docs, &holder, super::NOW, 1)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::claim_identity(&docs, &holder, super::NOW, 1),
        Ok(first.clone())
    );
    assert_ne!(
        super::super::claim_identity(&docs, &holder, super::NOW, 2),
        Ok(first.clone())
    );
    assert_ne!(
        super::super::claim_identity(&docs, &holder, super::NOW + 1, 1),
        Ok(first.clone())
    );
    assert_ne!(
        super::super::claim_identity(&docs, &super::agent("omp", "aspen3", "s2"), super::NOW, 1),
        Ok(first)
    );
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln docs", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    assert_eq!(claim.fence, super::super::FIRST_FLEET_FENCE);
    assert_eq!(registry.next_fence, super::super::FIRST_FLEET_FENCE + 1);
    let encoded = serde_json::to_string(&registry).unwrap_or_else(|_| unreachable!());
    let decoded: super::super::FleetClaimRegistry =
        serde_json::from_str(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, registry);
}

fn observe_mirror(
    registry: &super::super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    is_release: bool,
    status: super::super::MirrorStatus,
    ctx: &super::super::ClaimContext<'_>,
) -> super::super::FleetClaimRegistry {
    super::super::decide(
        registry,
        super::super::ClaimCommand::MirrorObserved {
            identity: identity.clone(),
            release: is_release,
            status,
        },
        ctx,
    )
    .unwrap_or_else(|_| unreachable!())
    .0
}

fn assert_release_mirror_learns_id(
    registry: &super::super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    ctx: &super::super::ClaimContext<'_>,
) {
    let registry = observe_mirror(
        registry,
        identity,
        true,
        super::super::MirrorStatus::Posted { message_id: None },
        ctx,
    );
    let registry = observe_mirror(
        &registry,
        identity,
        true,
        super::super::MirrorStatus::Posted {
            message_id: Some("<release@kiln>".to_string()),
        },
        ctx,
    );
    assert_eq!(
        registry
            .claims
            .get(identity)
            .map(|c| c.release_mirror.clone()),
        Some(super::super::MirrorStatus::Posted {
            message_id: Some("<release@kiln>".to_string())
        })
    );
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::MirrorObserved {
                identity: identity.clone(),
                release: true,
                status: super::super::MirrorStatus::Pending,
            },
            ctx
        ),
        "fleet_claim_mirror"
    );
}

#[test]
fn release_article_references_claim_and_learns_message_id() {
    let holder = super::agent("claude", "aspen3", "s-rel");
    let (registry, claim, _) = super::granted(
        &super::super::FleetClaimRegistry::default(),
        super::acquire_command("OnixResearch/kiln docs", &holder),
        &super::context(super::NOW, &[], &[]),
    );
    let ctx = super::context(super::NOW + 1, &[], &[]);
    assert_eq!(
        super::refused_code(
            &registry,
            super::super::ClaimCommand::MirrorObserved {
                identity: claim.identity.clone(),
                release: true,
                status: super::super::MirrorStatus::Unknown,
            },
            &ctx
        ),
        "fleet_claim_mirror"
    );
    let registry = observe_mirror(
        &registry,
        &claim.identity,
        false,
        super::super::MirrorStatus::Posted {
            message_id: Some("<claim@kiln>".to_string()),
        },
        &ctx,
    );
    let (registry, _, effects) = super::super::decide(
        &registry,
        super::super::ClaimCommand::Release {
            identity: claim.identity.clone(),
            fence: claim.fence,
            note: "docs landed".to_string(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let [
        super::super::ClaimEffect::PostRelease {
            subject,
            references,
            body,
            ..
        },
    ] = effects.as_slice()
    else {
        unreachable!()
    };
    assert_eq!(subject, "RELEASE onixresearch/kiln docs");
    assert_eq!(references.as_deref(), Some("<claim@kiln>"));
    assert!(body.contains("docs landed"));
    assert_release_mirror_learns_id(&registry, &claim.identity, &ctx);
}
