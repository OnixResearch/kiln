use super::*;
use crate::fleet::scope::parse_scope_text;
use alloc::vec;

const NOW: u64 = 1_800_000_000_000;
const COORDINATOR: &str = "britton-desktop";

fn content(character: char) -> ContentId {
    ContentId::from_blake3_hex(character.to_string().repeat(64)).unwrap_or_else(|_| unreachable!())
}

fn scope(text: &str) -> FleetScope {
    parse_scope_text(text).unwrap_or_else(|_| unreachable!())
}

fn agent(tool: &str, host: &str, session: &str) -> FleetAgent {
    FleetAgent {
        tool: tool.to_string(),
        host: host.to_string(),
        session: session.to_string(),
    }
}

fn context<'a>(
    now_ms: u64,
    attempts: &'a [AttemptScope],
    foreign: &'a [ForeignClaim],
) -> ClaimContext<'a> {
    ClaimContext {
        now_ms,
        attempts,
        foreign,
        coordinator: COORDINATOR,
    }
}

fn acquire_command(text: &str, holder: &FleetAgent) -> ClaimCommand {
    let parsed = scope(text);
    let lease_ms = default_lease_for(&parsed);
    ClaimCommand::Acquire {
        scope: parsed,
        holder: holder.clone(),
        purpose: "fleet slice".to_string(),
        lease_ms,
        attempt: None,
    }
}

fn granted(
    registry: &FleetClaimRegistry,
    command: ClaimCommand,
    context: &ClaimContext<'_>,
) -> (FleetClaimRegistry, FleetClaim, Vec<ClaimEffect>) {
    match decide(registry, command, context) {
        Ok((next, ClaimOutcome::Granted(claim), effects)) => (next, claim, effects),
        other => unreachable!("{other:?}"),
    }
}

fn outcome(
    registry: &FleetClaimRegistry,
    command: ClaimCommand,
    context: &ClaimContext<'_>,
) -> ClaimOutcome {
    decide(registry, command, context)
        .map(|(_, outcome, _)| outcome)
        .unwrap_or_else(|diagnostic| unreachable!("{diagnostic:?}"))
}

fn refused_code(
    registry: &FleetClaimRegistry,
    command: ClaimCommand,
    context: &ClaimContext<'_>,
) -> String {
    decide(registry, command, context)
        .err()
        .map(|diagnostic| diagnostic.code)
        .unwrap_or_else(|| unreachable!())
}

#[test]
// r[verify kiln.fleet.claims] r[verify kiln.fleet.claims.scenario.conflict]
fn conflicts_name_their_source() {
    let other = agent("codex", "aspen1", "s-other");
    let mine = agent("omp", "aspen3", "s-mine");
    let (registry, held, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln crates", &other),
        &context(NOW, &[], &[]),
    );
    let attempts = [AttemptScope {
        attempt: content('a'),
        scope: scope("OnixResearch/kiln crates/kiln-fleet"),
    }];
    let foreign = [ForeignClaim {
        scope: scope("aspen3 system"),
        message_id: "<claim@aspen3>".to_string(),
        author: "aspen3 <aspen3@swarm.local>".to_string(),
        date_unix_ms: NOW - 1_000,
    }];
    let context = context(NOW, &attempts, &foreign);

    assert_eq!(
        outcome(
            &registry,
            acquire_command("OnixResearch/kiln crates/kiln-core", &mine),
            &context
        ),
        ClaimOutcome::Conflict(ClaimConflict::Claim {
            identity: held.identity.clone(),
            holder: "codex on aspen1, session s-other".to_string(),
            scope: "onixresearch/kiln crates".to_string(),
        })
    );
    // An attempt scope is outside the other holder's claim only when the
    // claim does not cover it, so check the attempt against a fresh registry.
    assert_eq!(
        outcome(
            &FleetClaimRegistry::default(),
            acquire_command("OnixResearch/kiln crates/kiln-fleet/src", &mine),
            &context
        ),
        ClaimOutcome::Conflict(ClaimConflict::Attempt {
            attempt: content('a'),
            scope: "onixresearch/kiln crates/kiln-fleet".to_string(),
        })
    );
    assert_eq!(
        outcome(
            &registry,
            acquire_command("aspen3 kiln.service", &mine),
            &context
        ),
        ClaimOutcome::Conflict(ClaimConflict::Foreign {
            message_id: "<claim@aspen3>".to_string(),
            author: "aspen3 <aspen3@swarm.local>".to_string(),
            scope: "aspen3 system".to_string(),
        })
    );
    let (_, docs, effects) = granted(
        &registry,
        acquire_command("OnixResearch/kiln docs", &mine),
        &context,
    );
    assert_eq!(docs.scope, scope("onixresearch/kiln docs"));
    assert_eq!(effects.len(), 1);
}

#[test]
// r[verify kiln.fleet.claims]
fn holders_attempts_and_stale_sources_do_not_conflict() {
    let mine = agent("omp", "aspen3", "s-mine");
    let other = agent("codex", "aspen1", "s-other");
    let (registry, first, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln crates", &mine),
        &context(NOW, &[], &[]),
    );
    // Identical scope from the same holder is idempotent.
    assert_eq!(
        decide(
            &registry,
            acquire_command("onixresearch/kiln crates/", &mine),
            &context(NOW + 1, &[], &[])
        ),
        Ok((
            registry.clone(),
            ClaimOutcome::Existing(first.clone()),
            Vec::new()
        ))
    );
    // A narrower scope already covered by the same holder's live claim is subsumed (no duplicate fence).
    assert_eq!(
        decide(
            &registry,
            acquire_command("OnixResearch/kiln crates/kiln-core", &mine),
            &context(NOW + 2, &[], &[])
        ),
        Ok((
            registry.clone(),
            ClaimOutcome::Existing(first.clone()),
            Vec::new()
        ))
    );
    // The same session on another tool is another holder.
    assert!(matches!(
        outcome(
            &registry,
            acquire_command(
                "OnixResearch/kiln crates",
                &agent("claude", "aspen3", "s-mine")
            ),
            &context(NOW + 3, &[], &[])
        ),
        ClaimOutcome::Conflict(ClaimConflict::Claim { .. })
    ));
    // Expired claims no longer conflict, even before a sweep.
    let after = first.expires_ms;
    assert!(matches!(
        decide(
            &registry,
            acquire_command("OnixResearch/kiln crates", &other),
            &context(after + DEFAULT_CLAIM_LEASE_MS, &[], &[])
        ),
        Ok((_, ClaimOutcome::Granted(_), _))
    ));
    // The attempt's own claim does not conflict with that attempt.
    let attempts = [AttemptScope {
        attempt: content('a'),
        scope: scope("OnixResearch/kiln src"),
    }];
    let command = ClaimCommand::Acquire {
        scope: scope("OnixResearch/kiln src/lib.rs"),
        holder: other.clone(),
        purpose: "attempt work".to_string(),
        lease_ms: DEFAULT_CLAIM_LEASE_MS,
        attempt: Some(content('a')),
    };
    let (_, own, _) = granted(&registry, command, &context(NOW, &attempts, &[]));
    assert_eq!(own.attempt, Some(content('a')));
    // Foreign claims older than the stale window do not conflict.
    let foreign = [ForeignClaim {
        scope: scope("aspen3 system"),
        message_id: "<old@aspen3>".to_string(),
        author: "aspen3".to_string(),
        date_unix_ms: NOW - FOREIGN_CLAIM_STALE_MS - 1,
    }];
    assert!(matches!(
        decide(
            &registry,
            acquire_command("aspen3 system", &other),
            &context(NOW, &[], &foreign)
        ),
        Ok((_, ClaimOutcome::Granted(_), _))
    ));
}

#[test]
// r[verify kiln.fleet.claims]
fn malformed_acquisitions_are_refused() {
    let registry = FleetClaimRegistry::default();
    let context = context(NOW, &[], &[]);
    let base = |holder: FleetAgent, purpose: &str, lease_ms: u64| ClaimCommand::Acquire {
        scope: scope("OnixResearch/kiln docs"),
        holder,
        purpose: purpose.to_string(),
        lease_ms,
        attempt: None,
    };
    let holder = agent("omp", "aspen3", "s1");
    assert_eq!(
        refused_code(
            &registry,
            base(agent("omp", "aspen 3", "s1"), "x", DEFAULT_CLAIM_LEASE_MS),
            &context
        ),
        "fleet_claim_holder"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(agent("", "aspen3", "s1"), "x", DEFAULT_CLAIM_LEASE_MS),
            &context
        ),
        "fleet_claim_holder"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(holder.clone(), "", DEFAULT_CLAIM_LEASE_MS),
            &context
        ),
        "fleet_claim_purpose"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(
                holder.clone(),
                &"p".repeat(MAX_PURPOSE_BYTES + 1),
                DEFAULT_CLAIM_LEASE_MS
            ),
            &context
        ),
        "fleet_claim_purpose"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(holder.clone(), "a\nb", DEFAULT_CLAIM_LEASE_MS),
            &context
        ),
        "fleet_claim_purpose"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(holder.clone(), "x", MIN_CLAIM_LEASE_MS - 1),
            &context
        ),
        "fleet_claim_lease"
    );
    assert_eq!(
        refused_code(
            &registry,
            base(holder.clone(), "x", MAX_CLAIM_LEASE_MS + 1),
            &context
        ),
        "fleet_claim_lease"
    );
    // A secret-shaped purpose cannot be mirrored, so the claim is refused.
    assert_eq!(
        refused_code(
            &registry,
            base(holder.clone(), "token ghp_abc", DEFAULT_CLAIM_LEASE_MS),
            &context
        ),
        "fleet_claim_mirror"
    );
    let uncanonical = ClaimCommand::Acquire {
        scope: FleetScope {
            target: crate::fleet::FleetTarget::Repository("OnixResearch/kiln".to_string()),
            path: crate::fleet::ScopePath::Whole,
        },
        holder,
        purpose: "x".to_string(),
        lease_ms: DEFAULT_CLAIM_LEASE_MS,
        attempt: None,
    };
    assert_eq!(
        refused_code(&registry, uncanonical, &context),
        "fleet_scope"
    );
}

#[test]
// r[verify kiln.fleet.claims]
fn open_claims_are_bounded() {
    let mut registry = FleetClaimRegistry::default();
    for index in 0..MAX_OPEN_FLEET_CLAIMS {
        let holder = agent("omp", "aspen3", &format!("s{index}"));
        let (next, _, _) = granted(
            &registry,
            acquire_command(&format!("OnixResearch/kiln path{index}"), &holder),
            &context(NOW, &[], &[]),
        );
        registry = next;
    }
    assert_eq!(
        refused_code(
            &registry,
            acquire_command("OnixResearch/kiln last", &agent("omp", "aspen3", "last")),
            &context(NOW, &[], &[])
        ),
        "fleet_claim_limit"
    );
}

#[test]
// r[verify kiln.fleet.claims] r[verify kiln.fleet.claims.scenario.lease]
fn stale_fences_are_refused_and_sweeps_expire() {
    let holder = agent("omp", "aspen3", "s1");
    let (registry, claim, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln docs", &holder),
        &context(NOW, &[], &[]),
    );
    let ctx = context(NOW + 1_000, &[], &[]);
    let stale_renew = ClaimCommand::Renew {
        identity: claim.identity.clone(),
        fence: claim.fence - 1,
        lease_ms: DEFAULT_CLAIM_LEASE_MS,
    };
    assert_eq!(
        refused_code(&registry, stale_renew, &ctx),
        "fleet_claim_stale"
    );
    let stale_release = ClaimCommand::Release {
        identity: claim.identity.clone(),
        fence: claim.fence + 1,
        note: String::new(),
    };
    assert_eq!(
        refused_code(&registry, stale_release, &ctx),
        "fleet_claim_stale"
    );
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::Renew {
                identity: content('f'),
                fence: claim.fence,
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
            },
            &ctx
        ),
        "fleet_claim_unknown"
    );
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: claim.fence,
                lease_ms: MAX_CLAIM_LEASE_MS + 1,
            },
            &ctx
        ),
        "fleet_claim_lease"
    );
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: MirrorStatus::Posted {
                message_id: Some("<expired-claim@kiln>".to_string()),
            },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());

    let renewed = decide(
        &registry,
        ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: claim.fence,
            lease_ms: MAX_CLAIM_LEASE_MS,
        },
        &ctx,
    );
    let Ok((registry, ClaimOutcome::Renewed(renewed), effects)) = renewed else {
        unreachable!()
    };
    assert_eq!(renewed.expires_ms, NOW + 1_000 + MAX_CLAIM_LEASE_MS);
    assert!(effects.is_empty());

    // Before expiry a sweep changes nothing.
    let (unchanged, swept, effects) =
        decide(&registry, ClaimCommand::Sweep, &ctx).unwrap_or_else(|_| unreachable!());
    assert_eq!(unchanged, registry);
    assert_eq!(swept, ClaimOutcome::Swept(Vec::new()));
    assert!(effects.is_empty());

    let late = context(renewed.expires_ms, &[], &[]);
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::Renew {
                identity: claim.identity.clone(),
                fence: claim.fence,
                lease_ms: DEFAULT_CLAIM_LEASE_MS,
            },
            &late
        ),
        "fleet_claim_stale"
    );
    let (registry, swept, effects) =
        decide(&registry, ClaimCommand::Sweep, &late).unwrap_or_else(|_| unreachable!());
    assert_eq!(swept, ClaimOutcome::Swept(vec![claim.identity.clone()]));
    let expired = registry
        .claims
        .get(&claim.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        expired.state,
        ClaimState::Expired {
            at_ms: renewed.expires_ms
        }
    );
    assert!(matches!(
        effects.as_slice(),
        [ClaimEffect::PostRelease { subject, body, references: Some(parent), .. }]
            if subject == "RELEASE onixresearch/kiln docs" && body.contains(EXPIRED_RELEASE_REASON) && parent == "<expired-claim@kiln>"
    ));
    // A second sweep requests nothing more, and the expired claim is closed.
    let (_, swept, effects) =
        decide(&registry, ClaimCommand::Sweep, &late).unwrap_or_else(|_| unreachable!());
    assert_eq!(swept, ClaimOutcome::Swept(Vec::new()));
    assert!(effects.is_empty());
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::Release {
                identity: claim.identity,
                fence: claim.fence,
                note: String::new(),
            },
            &late
        ),
        "fleet_claim_stale"
    );
}

#[test]
// r[verify kiln.fleet.mirror] r[verify kiln.fleet.mirror.scenario.articles]
fn claim_and_release_articles_reference_the_claim() {
    let holder = agent("claude", "aspen3", "0b8d3f5e-6c1a-4c2e-9d7f-2f6e1b0a9c11");
    let (registry, claim, effects) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln docs", &holder),
        &context(NOW, &[], &[]),
    );
    assert_eq!(claim.claim_mirror, MirrorStatus::Pending);
    let [
        ClaimEffect::PostClaim {
            identity,
            subject,
            body,
        },
    ] = effects.as_slice()
    else {
        unreachable!()
    };
    assert_eq!(identity, &claim.identity);
    assert_eq!(subject, "CLAIM onixresearch/kiln docs");
    assert!(body.contains("purpose: fleet slice"));
    assert!(body.contains("expected lease: 60 minutes"));
    assert!(body.contains("— kiln on britton-desktop for claude on aspen3, session 0b8d3f5e-6c1"));
    assert_eq!(
        pending_mirror_effects(&registry, COORDINATOR),
        Ok(effects.clone())
    );

    let ctx = context(NOW + 1, &[], &[]);
    let posted = MirrorStatus::Posted {
        message_id: Some("<claim@kiln>".to_string()),
    };
    let (registry, recorded, effects) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: posted.clone(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(recorded, ClaimOutcome::Recorded);
    assert!(effects.is_empty());
    assert_eq!(
        pending_mirror_effects(&registry, COORDINATOR),
        Ok(Vec::new())
    );
    // A settled post cannot be rewritten; repeating it is idempotent.
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::MirrorObserved {
                identity: claim.identity.clone(),
                release: false,
                status: MirrorStatus::Failed,
            },
            &ctx
        ),
        "fleet_claim_mirror"
    );
    assert!(matches!(
        decide(
            &registry,
            ClaimCommand::MirrorObserved {
                identity: claim.identity.clone(),
                release: false,
                status: posted,
            },
            &ctx
        ),
        Ok((_, ClaimOutcome::Recorded, _))
    ));
    // No release article was requested while the claim is open.
    assert_eq!(
        refused_code(
            &registry,
            ClaimCommand::MirrorObserved {
                identity: claim.identity.clone(),
                release: true,
                status: MirrorStatus::Unknown,
            },
            &ctx
        ),
        "fleet_claim_mirror"
    );

    let (registry, released, effects) = decide(
        &registry,
        ClaimCommand::Release {
            identity: claim.identity.clone(),
            fence: claim.fence,
            note: "docs landed".to_string(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(released, ClaimOutcome::Released(_)));
    let [
        ClaimEffect::PostRelease {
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

    // An unknown release post is reconciled, never re-requested.
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: true,
            status: MirrorStatus::Unknown,
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        pending_mirror_effects(&registry, COORDINATOR),
        Ok(Vec::new())
    );
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: true,
            status: MirrorStatus::Posted { message_id: None },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: true,
            status: MirrorStatus::Posted {
                message_id: Some("<release@kiln>".to_string()),
            },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        registry
            .claims
            .get(&claim.identity)
            .map(|claim| claim.release_mirror.clone()),
        Some(MirrorStatus::Posted {
            message_id: Some("<release@kiln>".to_string())
        })
    );
    for status in [
        MirrorStatus::Pending,
        MirrorStatus::Posted {
            message_id: Some("bad id".to_string()),
        },
    ] {
        assert_eq!(
            refused_code(
                &registry,
                ClaimCommand::MirrorObserved {
                    identity: claim.identity.clone(),
                    release: true,
                    status,
                },
                &ctx
            ),
            "fleet_claim_mirror"
        );
    }
}

#[test]
// r[verify kiln.fleet.mirror]
fn release_waits_for_the_durable_claim_id() {
    let holder = agent("omp", "aspen3", "s1");
    let (registry, claim, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("aspen3 /var/lib/kiln", &holder),
        &context(NOW, &[], &[]),
    );
    let (registry, _, effects) = decide(
        &registry,
        ClaimCommand::Release {
            identity: claim.identity.clone(),
            fence: claim.fence,
            note: String::new(),
        },
        &context(NOW + 5, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(effects.is_empty());
    assert!(matches!(
        pending_mirror_effects(&registry, COORDINATOR).as_deref(),
        Ok([ClaimEffect::PostClaim { .. }])
    ));

    let ctx = context(NOW + 6, &[], &[]);
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: MirrorStatus::Posted { message_id: None },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        pending_mirror_effects(&registry, COORDINATOR),
        Ok(Vec::new())
    );
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity,
            release: false,
            status: MirrorStatus::Posted {
                message_id: Some("<recovered@kiln>".to_string()),
            },
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let snapshot = serde_json::to_vec(&registry).unwrap_or_else(|_| unreachable!());
    let restored: FleetClaimRegistry =
        serde_json::from_slice(&snapshot).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        pending_mirror_effects(&restored, COORDINATOR).as_deref(),
        Ok([ClaimEffect::PostRelease { references: Some(parent), body, .. }])
            if parent == "<recovered@kiln>" && body.contains(DEFAULT_RELEASE_REASON)
    ));
}

#[test]
// r[verify kiln.fleet.mirror]
fn renewed_claim_preserves_initial_fence_and_threads_release_after_claim_id_arrives() {
    let holder = agent("omp", "aspen3", "s1");
    let (registry, claim, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln crates/kiln-fleet", &holder),
        &context(NOW, &[], &[]),
    );
    assert_eq!(claim.initial_fence, Some(claim.fence));
    let (mut registry, _, _) = decide(
        &registry,
        ClaimCommand::Renew {
            identity: claim.identity.clone(),
            fence: claim.fence,
            lease_ms: MAX_CLAIM_LEASE_MS,
        },
        &context(NOW + 1_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    // Simulate a fence bump on renewal while initial_fence retains the original CLAIM fence.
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
            .map(FleetClaim::initial_fence),
        Some(claim.fence)
    );
    assert!(matches!(
        pending_mirror_effects(&registry, COORDINATOR).as_deref(),
        Ok([ClaimEffect::PostClaim { body, .. }]) if body.contains(&format!("fence: {}\n", claim.fence))
    ));
    let (registry, _, _) = decide(
        &registry,
        ClaimCommand::MirrorObserved {
            identity: claim.identity.clone(),
            release: false,
            status: MirrorStatus::Posted {
                message_id: Some("<renewed-claim@kiln>".to_string()),
            },
        },
        &context(NOW + 2_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    let (_, _, effects) = decide(
        &registry,
        ClaimCommand::Release {
            identity: claim.identity,
            fence: updated_fence,
            note: "done".to_string(),
        },
        &context(NOW + 3_000, &[], &[]),
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        effects.as_slice(),
        [ClaimEffect::PostRelease { references: Some(parent), body, .. }]
            if parent == "<renewed-claim@kiln>" && body.contains(&format!("fence: {updated_fence}\n"))
    ));
}

#[test]
// r[verify kiln.fleet.claims]
fn identities_are_deterministic_and_registry_round_trips() {
    let holder = agent("omp", "aspen3", "s1");
    let docs = scope("OnixResearch/kiln docs");
    let first = claim_identity(&docs, &holder, NOW, 1).unwrap_or_else(|_| unreachable!());
    assert_eq!(claim_identity(&docs, &holder, NOW, 1), Ok(first.clone()));
    assert_ne!(claim_identity(&docs, &holder, NOW, 2), Ok(first.clone()));
    assert_ne!(
        claim_identity(&docs, &holder, NOW + 1, 1),
        Ok(first.clone())
    );
    assert_ne!(
        claim_identity(&docs, &agent("omp", "aspen3", "s2"), NOW, 1),
        Ok(first)
    );
    let (registry, claim, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln docs", &holder),
        &context(NOW, &[], &[]),
    );
    assert_eq!(claim.fence, FIRST_FLEET_FENCE);
    assert_eq!(registry.next_fence, FIRST_FLEET_FENCE + 1);
    let encoded = serde_json::to_string(&registry).unwrap_or_else(|_| unreachable!());
    let decoded: FleetClaimRegistry =
        serde_json::from_str(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, registry);
}

#[test]
fn anti_overclaim_subsumption_widening_narrowing_and_holder_bounds() {
    let holder = agent("omp", "britton-desktop", "s1");
    let other = agent("codex", "aspen3", "s2");
    let ctx = context(NOW, &[], &[]);

    // 1. Holding whole repo subsumes narrower path (returns Existing, no duplicate fence!)
    let (reg, whole, _) = granted(
        &FleetClaimRegistry::default(),
        acquire_command("OnixResearch/kiln .", &holder),
        &ctx,
    );
    assert_eq!(
        outcome(
            &reg,
            acquire_command("OnixResearch/kiln crates/kiln-core", &holder),
            &ctx
        ),
        ClaimOutcome::Existing(whole.clone())
    );

    // 2. Atomic Narrow sheds whole-repo lock down to crates/kiln-core without extending lease
    let (reg, narrowed_out, _) = decide(
        &reg,
        ClaimCommand::Narrow {
            identity: whole.identity.clone(),
            fence: whole.fence,
            new_scope: scope("OnixResearch/kiln crates/kiln-core"),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let ClaimOutcome::Narrowed(narrowed) = narrowed_out else {
        unreachable!("expected Narrowed");
    };
    assert!(narrowed.expires_ms <= whole.expires_ms);
    // Other holder can now claim disjoint docs!
    let (reg, other_docs, _) = granted(
        &reg,
        acquire_command("OnixResearch/kiln docs", &other),
        &ctx,
    );

    // 3. Implicit Acquire widening over own narrower claim is REFUSED with fleet_claim_overclaim
    assert_eq!(
        refused_code(&reg, acquire_command("OnixResearch/kiln .", &holder), &ctx),
        "fleet_claim_overclaim"
    );

    // 4. Explicit Widen onto whole repo returns Conflict against `other_docs` while
    //    preserving `holder`'s narrower claim intact (zero TOCTOU drop!)
    let (after_conflict, widen_conflict, _) = decide(
        &reg,
        ClaimCommand::Widen {
            identity: narrowed.identity.clone(),
            fence: narrowed.fence,
            new_scope: scope("OnixResearch/kiln ."),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(widen_conflict, ClaimOutcome::Conflict(_)));
    assert_eq!(after_conflict, reg);

    // Once `other_docs` releases, explicit Widen succeeds atomically!
    let (reg, _, _) = decide(
        &reg,
        ClaimCommand::Release {
            identity: other_docs.identity,
            fence: other_docs.fence,
            note: "done".to_string(),
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    let (reg, widened_out, _) = decide(
        &reg,
        ClaimCommand::Widen {
            identity: narrowed.identity.clone(),
            fence: narrowed.fence,
            new_scope: scope("OnixResearch/kiln ."),
            lease_ms: DEFAULT_CLAIM_LEASE_MS,
        },
        &ctx,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(matches!(widened_out, ClaimOutcome::Widened(_)));
    assert_eq!(reg.live(NOW).count(), 1);

    // 5. Whole-machine lease > 30m refused; 2nd simultaneous whole-machine claim refused
    assert_eq!(
        refused_code(
            &reg,
            ClaimCommand::Acquire {
                scope: scope("britton-desktop system"),
                holder: holder.clone(),
                purpose: "deploy".to_string(),
                lease_ms: MAX_WHOLE_MACHINE_LEASE_MS + 1,
                attempt: None,
            },
            &ctx,
        ),
        "fleet_claim_lease"
    );
    let (reg, _, _) = granted(
        &reg,
        acquire_command("britton-desktop system", &holder),
        &ctx,
    );
    assert_eq!(
        refused_code(&reg, acquire_command("aspen3 system", &holder), &ctx),
        "fleet_claim_holder_limit"
    );
    // Whole-target cap (2: already hold kiln . + britton-desktop system) refuses 3rd whole claim
    assert_eq!(
        refused_code(
            &reg,
            acquire_command("OnixResearch/lattice .", &holder),
            &ctx
        ),
        "fleet_claim_holder_limit"
    );
    // Narrow claim on another repo IS still admitted!
    assert!(matches!(
        outcome(
            &reg,
            acquire_command("OnixResearch/lattice crates/lattice-core", &holder),
            &ctx
        ),
        ClaimOutcome::Granted(_)
    ));
}

#[test]
fn claim_state_machine_invariants_hold_under_exhaustive_bfs() {
    use alloc::collections::VecDeque;

    fn assert_invariants(registry: &FleetClaimRegistry, now_ms: u64) {
        let live: Vec<&FleetClaim> = registry.live(now_ms).collect();
        // I1 + I2a: strict pairwise disjointness across ALL live claims (even same holder)
        for (idx, left) in live.iter().enumerate() {
            for right in live.iter().skip(idx + 1) {
                assert!(
                    !overlaps(&left.scope, &right.scope),
                    "overlapping live claims: {} vs {}",
                    left.scope.text(),
                    right.scope.text()
                );
            }
            // I3: bounded remaining lease per scope
            assert!(
                left.expires_ms.saturating_sub(now_ms) <= max_lease_for(&left.scope),
                "lease exceeded scope bound"
            );
            // I5: strict fence bound
            assert!(left.fence < registry.next_fence);
        }
        // I2b: per-holder caps
        let mut counts: BTreeMap<&FleetAgent, (usize, usize, usize)> = BTreeMap::new();
        for claim in &live {
            let entry = counts.entry(&claim.holder).or_default();
            entry.0 += 1;
            if claim.scope.is_whole() {
                entry.1 += 1;
            }
            if claim.scope.is_whole_machine() {
                entry.2 += 1;
            }
        }
        for (total, whole, whole_machine) in counts.values().copied() {
            assert!(total <= MAX_OPEN_CLAIMS_PER_HOLDER);
            assert!(whole <= MAX_WHOLE_CLAIMS_PER_HOLDER);
            assert!(whole_machine <= MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER);
        }
    }

    let scopes = [
        scope("o/r ."),
        scope("o/r a"),
        scope("o/r a/b"),
        scope("o/r c"),
        scope("m1 system"),
        scope("m2 system"),
    ];
    let holders = [agent("omp", "h1", "s1"), agent("codex", "h2", "s2")];
    let mut queue = VecDeque::new();
    queue.push_back((FleetClaimRegistry::default(), NOW));

    let mut explored = 0usize;
    let max_explored = 120usize;
    while let Some((reg, now_ms)) = queue.pop_front() {
        assert_invariants(&reg, now_ms);
        explored += 1;
        if explored >= max_explored {
            break;
        }
        let ctx = context(now_ms, &[], &[]);
        if reg.next_fence <= 4 {
            for holder in &holders {
                for sc in &scopes {
                    let cmd = ClaimCommand::Acquire {
                        scope: sc.clone(),
                        holder: holder.clone(),
                        purpose: "bfs".to_string(),
                        lease_ms: default_lease_for(sc),
                        attempt: None,
                    };
                    if let Ok((next, ClaimOutcome::Granted(_), _)) = decide(&reg, cmd, &ctx) {
                        assert_invariants(&next, now_ms);
                        queue.push_back((next, now_ms));
                    }
                }
            }
        }
        for claim in reg.claims.values() {
            if let Ok((next, _, _)) = decide(
                &reg,
                ClaimCommand::Release {
                    identity: claim.identity.clone(),
                    fence: claim.fence,
                    note: "rel".to_string(),
                },
                &ctx,
            ) {
                assert_invariants(&next, now_ms);
            }
            for sc in &scopes {
                match decide(
                    &reg,
                    ClaimCommand::Widen {
                        identity: claim.identity.clone(),
                        fence: claim.fence,
                        new_scope: sc.clone(),
                        lease_ms: default_lease_for(sc),
                    },
                    &ctx,
                ) {
                    Ok((next, ClaimOutcome::Widened(_), _)) => {
                        assert_invariants(&next, now_ms);
                        if reg.next_fence <= 4 {
                            queue.push_back((next, now_ms));
                        }
                    }
                    Ok((next, ClaimOutcome::Conflict(_), _)) => {
                        // I7: No-TOCTOU-Drop atomicity on conflict
                        assert_eq!(next, reg);
                    }
                    Ok(_) | Err(_) => {}
                }
                if let Ok((next, ClaimOutcome::Narrowed(narrowed), _)) = decide(
                    &reg,
                    ClaimCommand::Narrow {
                        identity: claim.identity.clone(),
                        fence: claim.fence,
                        new_scope: sc.clone(),
                    },
                    &ctx,
                ) {
                    assert!(narrowed.expires_ms <= claim.expires_ms);
                    assert_invariants(&next, now_ms);
                }
            }
        }
        // I3 Liveness: advancing past MAX_CLAIM_LEASE_MS + Sweep clears 100% of live claims
        let far = now_ms + MAX_CLAIM_LEASE_MS + MS_PER_MINUTE;
        let (swept, _, _) = decide(&reg, ClaimCommand::Sweep, &context(far, &[], &[]))
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(swept.live(far).count(), 0);
    }
}
