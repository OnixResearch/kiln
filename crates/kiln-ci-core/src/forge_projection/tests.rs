use super::*;
use alloc::vec;
use alloc::vec::Vec;

const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const SHA_C: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn repo() -> RepositoryKey {
    RepositoryKey::parse("OnixResearch/Kiln").unwrap_or_else(|_| unreachable!())
}

fn sha(value: &str) -> RevisionSha {
    RevisionSha::parse(value).unwrap_or_else(|_| unreachable!())
}

fn candidate(
    forge: ForgeKind,
    revision: &str,
    kind: ProjectedRevisionKind,
    generation: u64,
) -> AdmittedCandidate {
    AdmittedCandidate {
        forge,
        repository: repo(),
        revision: sha(revision),
        candidate_id: format!("candidate-{revision}"),
        kind,
        generation,
    }
}

fn hint(forge: ForgeKind, revision: &str, reference: &str, pr: Option<u64>) -> SourceHint {
    SourceHint::new(
        forge,
        "onixresearch/kiln",
        revision,
        Some(reference),
        pr,
        "d-1",
    )
    .unwrap_or_else(|_| unreachable!())
}

fn bind(hint: &SourceHint, admitted: &[AdmittedCandidate]) -> CandidateBinding {
    bind_hint(hint, admitted).unwrap_or_else(|_| unreachable!())
}

fn update(
    binding: &CandidateBinding,
    context: &str,
    sequence: u64,
    state: CommitState,
) -> StatusUpdate {
    StatusUpdate::for_binding(
        binding,
        StatusContext::parse(context).unwrap_or_else(|_| unreachable!()),
        sequence,
        state,
        "Kiln",
        "run-1",
    )
    .unwrap_or_else(|_| unreachable!())
}

fn outbox() -> StatusOutbox {
    StatusOutbox::new(OutboxLimits {
        max_entries: 4,
        retry: RetryPolicy {
            base_delay_ms: 100,
            max_delay_ms: 1_000,
            max_attempts: 3,
        },
    })
    .unwrap_or_else(|_| unreachable!())
}

fn rows(statuses: &[(&str, AttributeStatus)]) -> Vec<AttributeRow> {
    statuses
        .iter()
        .map(|(attribute, status)| AttributeRow {
            attribute: (*attribute).to_owned(),
            status: *status,
        })
        .collect()
}

#[test]
fn identities_admit_exact_values_and_reject_malformed_ones() {
    assert!(RevisionSha::parse(SHA_A).is_ok());
    assert!(RevisionSha::parse(&"a".repeat(64)).is_ok());
    let zero = "0".repeat(40);
    for bad in [
        "",
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        zero.as_str(),
        "abc",
    ] {
        assert_eq!(
            RevisionSha::parse(bad),
            Err(ProjectionError::InvalidRevision)
        );
    }
    assert_eq!(repo().as_str(), "onixresearch/kiln");
    for bad in ["kiln", "a/b/c", "/kiln", "a/..", "a b/c", ""] {
        assert_eq!(
            RepositoryKey::parse(bad),
            Err(ProjectionError::InvalidRepository)
        );
    }
    assert!(StatusContext::parse(" kiln").is_err());
    assert!(StatusContext::parse(&"x".repeat(MAX_CONTEXT_BYTES + 1)).is_err());
    assert_eq!(StatusContext::aggregate().kind(), ContextKind::Aggregate);
    let long = "checks.x86_64-linux.".repeat(10);
    let shortened = StatusContext::for_attribute(&long).unwrap_or_else(|_| unreachable!());
    assert_eq!(shortened.as_str().len(), MAX_CONTEXT_BYTES);
    assert_eq!(shortened.kind(), ContextKind::Attribute);
    let other =
        StatusContext::for_attribute(&format!("{long}x")).unwrap_or_else(|_| unreachable!());
    assert_ne!(shortened, other);
    assert!(StatusContext::for_attribute("has space").is_err());
}

#[test]
fn forge_channels_use_check_runs_only_where_supported() {
    assert_eq!(
        ForgeKind::GitHub.channel_for(ContextKind::Attribute),
        DeliveryChannel::CheckRun
    );
    assert_eq!(
        ForgeKind::GitHub.channel_for(ContextKind::Aggregate),
        DeliveryChannel::CommitStatus
    );
    assert_eq!(
        ForgeKind::Gitea.channel_for(ContextKind::Attribute),
        DeliveryChannel::CommitStatus
    );
    assert!(!ForgeKind::Gitea.supports_check_runs());
}

#[test]
fn hints_bind_only_admitted_candidates_and_never_grant_branch_trust() {
    let admitted = [
        candidate(
            ForgeKind::GitHub,
            SHA_A,
            ProjectedRevisionKind::PullRequestHead { number: 7 },
            1,
        ),
        candidate(
            ForgeKind::GitHub,
            SHA_B,
            ProjectedRevisionKind::MergeTrainSynthesized {
                train_generation: 3,
            },
            3,
        ),
    ];
    // A push hint claiming the default branch still binds the admitted kind.
    let binding = bind(
        &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
        &admitted,
    );
    assert_eq!(
        binding.kind,
        ProjectedRevisionKind::PullRequestHead { number: 7 }
    );
    assert_eq!(binding.lane, Lane::PullRequest(7));
    // Unadmitted SHA, foreign forge, and contradictory PR claims never bind.
    assert_eq!(
        bind_hint(
            &hint(ForgeKind::GitHub, SHA_C, "refs/heads/main", None),
            &admitted
        ),
        Err(BindingRefusal::Unadmitted)
    );
    assert_eq!(
        bind_hint(
            &hint(ForgeKind::Gitea, SHA_A, "refs/heads/x", Some(7)),
            &admitted
        ),
        Err(BindingRefusal::Unadmitted)
    );
    assert_eq!(
        bind_hint(
            &hint(ForgeKind::GitHub, SHA_B, "refs/pull/9/head", Some(9)),
            &admitted
        ),
        Err(BindingRefusal::KindConflict)
    );
    assert_eq!(
        bind_hint(
            &hint(ForgeKind::GitHub, SHA_A, "refs/pull/8/head", Some(8)),
            &admitted
        ),
        Err(BindingRefusal::KindConflict)
    );
    // Synthesized candidates keep their kind and lane.
    let train = bind(
        &hint(ForgeKind::GitHub, SHA_B, "refs/heads/train", None),
        &admitted,
    );
    assert_eq!(train.lane, Lane::MergeTrain);
    // Same SHA admitted twice needs a PR claim to disambiguate.
    let doubled = [
        admitted.first().cloned().unwrap_or_else(|| unreachable!()),
        candidate(
            ForgeKind::GitHub,
            SHA_A,
            ProjectedRevisionKind::DefaultBranch,
            4,
        ),
    ];
    assert_eq!(
        bind_hint(
            &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
            &doubled
        ),
        Err(BindingRefusal::Ambiguous)
    );
    assert_eq!(
        bind(
            &hint(ForgeKind::GitHub, SHA_A, "refs/pull/7/head", Some(7)),
            &doubled
        )
        .kind,
        ProjectedRevisionKind::PullRequestHead { number: 7 }
    );
    assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, None, Some(0), "d").is_err());
    assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, Some(""), None, "d").is_err());
    assert!(SourceHint::new(ForgeKind::GitHub, "a/b", SHA_A, None, None, "").is_err());
}

#[test]
fn aggregate_reducer_never_turns_incomplete_or_errored_matrices_green() {
    use AttributeStatus::*;
    assert_eq!(
        reduce_aggregate(&rows(&[("a", Succeeded), ("b", Skipped)]), true).state,
        CommitState::Success
    );
    assert_eq!(
        reduce_aggregate(&rows(&[("a", Succeeded)]), false).state,
        CommitState::Pending
    );
    assert_eq!(reduce_aggregate(&[], true).state, CommitState::Error);
    assert_eq!(
        reduce_aggregate(&rows(&[("a", Running), ("b", Failed)]), false).state,
        CommitState::Failure
    );
    assert_eq!(
        reduce_aggregate(&rows(&[("a", DependencyFailed)]), true).state,
        CommitState::Failure
    );
    assert_eq!(
        reduce_aggregate(&rows(&[("a", Queued), ("b", Cancelled)]), true).state,
        CommitState::Pending
    );
    let errored = reduce_aggregate(&rows(&[("a", Succeeded), ("b", Unknown)]), true);
    assert_eq!(errored.state, CommitState::Error);
    assert_eq!(errored.summary.total, 2);
    assert!(errored.description.chars().count() <= MAX_DESCRIPTION_CHARS);
}

#[test]
fn outbox_coalesces_replays_and_never_lets_stale_versions_overwrite() {
    let admitted = [candidate(
        ForgeKind::GitHub,
        SHA_A,
        ProjectedRevisionKind::PullRequestHead { number: 7 },
        1,
    )];
    let binding = bind(
        &hint(ForgeKind::GitHub, SHA_A, "refs/pull/7/head", Some(7)),
        &admitted,
    );
    let mut outbox = outbox();
    let pending = update(&binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
    assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Accepted);
    // Webhook replay of the same version is a duplicate.
    assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Duplicate);
    let success = update(&binding, AGGREGATE_CONTEXT, 2, CommitState::Success);
    assert_eq!(
        outbox.enqueue(success.clone()),
        EnqueueOutcome::Coalesced {
            replaced: pending.version
        }
    );
    // An older version never overwrites the newer one.
    assert_eq!(outbox.enqueue(pending.clone()), EnqueueOutcome::Stale);
    let due = outbox.due(0, 8);
    assert_eq!(due.len(), 1);
    assert_eq!(
        due.first().map(|request| request.state),
        Some(CommitState::Success)
    );
    assert_eq!(
        due.first().map(|request| request.channel),
        Some(DeliveryChannel::CommitStatus)
    );
    assert_eq!(
        outbox.record_delivery(&success.key, success.version, DeliveryResult::Delivered, 1),
        DeliveryRecord::Delivered
    );
    assert!(outbox.due(2, 8).is_empty());
    // Replays after delivery stay duplicates; stale results are ignored.
    assert_eq!(outbox.enqueue(success.clone()), EnqueueOutcome::Duplicate);
    assert_eq!(
        outbox.record_delivery(&pending.key, pending.version, DeliveryResult::Delivered, 3),
        DeliveryRecord::Superseded
    );
    // Same version with different content is refused as stale.
    let mut conflicting = success.clone();
    conflicting.state = CommitState::Failure;
    assert_eq!(outbox.enqueue(conflicting), EnqueueOutcome::Stale);
}

#[test]
fn force_push_supersedes_old_revision_and_active_candidate_converges() {
    let old = [candidate(
        ForgeKind::Gitea,
        SHA_A,
        ProjectedRevisionKind::PullRequestHead { number: 3 },
        1,
    )];
    let new = [candidate(
        ForgeKind::Gitea,
        SHA_B,
        ProjectedRevisionKind::PullRequestHead { number: 3 },
        2,
    )];
    let old_binding = bind(
        &hint(ForgeKind::Gitea, SHA_A, "refs/pull/3/head", Some(3)),
        &old,
    );
    let new_binding = bind(
        &hint(ForgeKind::Gitea, SHA_B, "refs/pull/3/head", Some(3)),
        &new,
    );
    let mut outbox = outbox();
    let old_pending = update(&old_binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
    assert_eq!(
        outbox.enqueue(old_pending.clone()),
        EnqueueOutcome::Accepted
    );
    // Force push: the new head drops the undelivered old entry.
    assert_eq!(
        outbox.advance_lane(
            ForgeKind::Gitea,
            &repo(),
            Lane::PullRequest(3),
            &sha(SHA_B),
            2
        ),
        LaneAdvance::Advanced { dropped: 1 }
    );
    assert!(outbox.entry(&old_pending.key).is_none());
    // A late result for the old revision is superseded and never published.
    let old_done = update(&old_binding, AGGREGATE_CONTEXT, 5, CommitState::Success);
    assert_eq!(outbox.enqueue(old_done), EnqueueOutcome::Superseded);
    assert_eq!(
        outbox.advance_lane(
            ForgeKind::Gitea,
            &repo(),
            Lane::PullRequest(3),
            &sha(SHA_A),
            2
        ),
        LaneAdvance::Stale
    );
    let new_done = update(&new_binding, AGGREGATE_CONTEXT, 1, CommitState::Success);
    assert_eq!(outbox.enqueue(new_done.clone()), EnqueueOutcome::Accepted);
    let due = outbox.due(0, 8);
    assert_eq!(due.len(), 1);
    assert_eq!(
        due.first().map(|request| &request.key.revision_sha),
        Some(&sha(SHA_B))
    );
    assert_eq!(
        outbox.lane_head(ForgeKind::Gitea, &repo(), Lane::PullRequest(3)),
        Some((&sha(SHA_B), 2))
    );
}

#[test]
fn rate_limits_back_off_forge_wide_coalesce_and_bound_retries() {
    let admitted = [candidate(
        ForgeKind::GitHub,
        SHA_A,
        ProjectedRevisionKind::DefaultBranch,
        1,
    )];
    let binding = bind(
        &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
        &admitted,
    );
    let mut outbox = outbox();
    let first = update(&binding, AGGREGATE_CONTEXT, 1, CommitState::Pending);
    let attr = update(&binding, "kiln/ci/checks.test", 1, CommitState::Pending);
    assert_eq!(outbox.enqueue(first.clone()), EnqueueOutcome::Accepted);
    assert_eq!(outbox.enqueue(attr.clone()), EnqueueOutcome::Accepted);
    assert_eq!(
        outbox.record_delivery(
            &first.key,
            first.version,
            classify_http_status(429, Some(500)),
            1_000
        ),
        DeliveryRecord::Retrying {
            next_attempt_at_ms: 1_500
        }
    );
    // The 429 pauses the whole forge, including the other entry.
    assert!(outbox.due(1_200, 8).is_empty());
    assert_eq!(
        outbox.rate_limited_until(ForgeKind::GitHub, 1_200),
        Some(1_500)
    );
    // Newer versions coalesce during the window without resetting backoff.
    let second = update(&binding, AGGREGATE_CONTEXT, 2, CommitState::Pending);
    let third = update(&binding, AGGREGATE_CONTEXT, 3, CommitState::Success);
    assert!(matches!(
        outbox.enqueue(second),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert!(matches!(
        outbox.enqueue(third.clone()),
        EnqueueOutcome::Coalesced { .. }
    ));
    assert_eq!(
        outbox.entry(&third.key).map(|entry| entry.attempts),
        Some(1)
    );
    let due = outbox.due(1_500, 8);
    assert_eq!(due.len(), 2);
    let aggregate = due
        .iter()
        .find(|request| request.key.context.kind() == ContextKind::Aggregate);
    assert_eq!(
        aggregate.map(|request| request.version),
        Some(third.version)
    );
    assert_eq!(
        due.iter()
            .find(|request| request.key.context.kind() == ContextKind::Attribute)
            .map(|request| request.channel),
        Some(DeliveryChannel::CheckRun)
    );
    // 5xx retries are bounded; the budget exhausts into Abandoned.
    assert!(matches!(
        outbox.record_delivery(
            &attr.key,
            attr.version,
            classify_http_status(502, None),
            1_500
        ),
        DeliveryRecord::Retrying { .. }
    ));
    assert!(matches!(
        outbox.record_delivery(
            &attr.key,
            attr.version,
            classify_http_status(503, None),
            1_700
        ),
        DeliveryRecord::Retrying { .. }
    ));
    assert_eq!(
        outbox.record_delivery(
            &attr.key,
            attr.version,
            classify_http_status(500, None),
            2_200
        ),
        DeliveryRecord::Abandoned
    );
    // Permanent 4xx abandons immediately; a newer version reopens it.
    assert_eq!(
        outbox.record_delivery(
            &third.key,
            third.version,
            classify_http_status(422, None),
            1_600
        ),
        DeliveryRecord::Abandoned
    );
    let fourth = update(&binding, AGGREGATE_CONTEXT, 4, CommitState::Success);
    assert_eq!(outbox.enqueue(fourth), EnqueueOutcome::Accepted);
    assert_eq!(
        classify_http_status(403, Some(10)),
        DeliveryResult::RateLimited {
            retry_after_ms: Some(10)
        }
    );
    assert_eq!(
        classify_http_status(403, None),
        DeliveryResult::Rejected { status: 403 }
    );
    assert_eq!(classify_http_status(201, None), DeliveryResult::Delivered);
    assert_eq!(
        classify_http_status(408, None),
        DeliveryResult::ServerError { status: 408 }
    );
}

#[test]
fn retry_delays_are_exponential_bounded_and_limits_validated() {
    let policy = RetryPolicy {
        base_delay_ms: 100,
        max_delay_ms: 1_000,
        max_attempts: 3,
    };
    assert_eq!(policy.delay_ms(1, None), 100);
    assert_eq!(policy.delay_ms(2, None), 200);
    assert_eq!(policy.delay_ms(4, None), 800);
    assert_eq!(policy.delay_ms(60, None), 1_000);
    assert_eq!(policy.delay_ms(1, Some(u64::MAX)), 1_000);
    for invalid in [
        OutboxLimits {
            max_entries: 0,
            retry: policy,
        },
        OutboxLimits {
            max_entries: MAX_OUTBOX_ENTRIES + 1,
            retry: policy,
        },
        OutboxLimits {
            max_entries: 1,
            retry: RetryPolicy {
                base_delay_ms: 0,
                ..policy
            },
        },
        OutboxLimits {
            max_entries: 1,
            retry: RetryPolicy {
                max_delay_ms: 50,
                ..policy
            },
        },
        OutboxLimits {
            max_entries: 1,
            retry: RetryPolicy {
                max_attempts: 0,
                ..policy
            },
        },
    ] {
        assert_eq!(
            StatusOutbox::new(invalid).err(),
            Some(ProjectionError::InvalidLimits)
        );
    }
    assert!(StatusOutbox::new(OutboxLimits::reviewed()).is_ok());
}

#[test]
fn outbox_is_bounded_evicts_only_delivered_and_round_trips_snapshots() {
    let admitted = [candidate(
        ForgeKind::GitHub,
        SHA_A,
        ProjectedRevisionKind::DefaultBranch,
        1,
    )];
    let binding = bind(
        &hint(ForgeKind::GitHub, SHA_A, "refs/heads/main", None),
        &admitted,
    );
    let mut outbox = outbox();
    let updates: Vec<StatusUpdate> = (0..4)
        .map(|index| {
            update(
                &binding,
                &format!("kiln/ci/a{index}"),
                1,
                CommitState::Pending,
            )
        })
        .collect();
    for item in &updates {
        assert_eq!(outbox.enqueue(item.clone()), EnqueueOutcome::Accepted);
    }
    let extra = update(&binding, "kiln/ci/extra", 1, CommitState::Pending);
    assert_eq!(outbox.enqueue(extra.clone()), EnqueueOutcome::Full);
    let first = updates.first().unwrap_or_else(|| unreachable!());
    assert_eq!(
        outbox.record_delivery(&first.key, first.version, DeliveryResult::Delivered, 0),
        DeliveryRecord::Delivered
    );
    assert_eq!(outbox.enqueue(extra.clone()), EnqueueOutcome::Accepted);
    assert_eq!(outbox.len(), 4);
    assert!(outbox.entry(&first.key).is_none());

    let snapshot = outbox.snapshot();
    let restored =
        StatusOutbox::restore(snapshot.clone(), outbox.limits()).unwrap_or_else(|_| unreachable!());
    assert_eq!(restored, outbox);
    let mut foreign = snapshot.clone();
    foreign.schema = "other".to_owned();
    assert_eq!(
        StatusOutbox::restore(foreign, outbox.limits()).err(),
        Some(ProjectionError::InvalidSnapshot)
    );
    let mut orphan = snapshot.clone();
    orphan.lanes.clear();
    assert!(StatusOutbox::restore(orphan, outbox.limits()).is_err());
    let mut doubled = snapshot;
    if let Some(entry) = doubled.entries.first().cloned() {
        doubled.entries.push(entry);
    }
    assert!(StatusOutbox::restore(doubled, outbox.limits()).is_err());
    assert_ne!(first.key.identity(), extra.key.identity());
    assert_eq!(first.key.identity().len(), 64);
}

#[test]
fn matrix_pages_are_bounded_ordered_and_summarize_the_whole_matrix() {
    use AttributeStatus::*;
    let matrix = rows(&[
        ("d", Failed),
        ("a", Succeeded),
        ("c", Running),
        ("b", Succeeded),
        ("e", Succeeded),
    ]);
    let request = MatrixPageRequest::new(Some(2), None, None).unwrap_or_else(|_| unreachable!());
    let first = paginate_matrix(&matrix, &request, false);
    assert_eq!(
        first
            .rows
            .iter()
            .map(|row| row.attribute.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(first.next_cursor.as_deref(), Some("b"));
    assert_eq!(first.total_rows, 5);
    assert_eq!(first.summary.failed, 1);
    assert_eq!(first.aggregate, CommitState::Failure);
    let second_request = MatrixPageRequest::new(Some(2), first.next_cursor.as_deref(), None)
        .unwrap_or_else(|_| unreachable!());
    let second = paginate_matrix(&matrix, &second_request, false);
    assert_eq!(second.next_cursor.as_deref(), Some("d"));
    let last_request =
        MatrixPageRequest::new(Some(2), Some("d"), None).unwrap_or_else(|_| unreachable!());
    let last = paginate_matrix(&matrix, &last_request, false);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.next_cursor, None);
    let failed =
        MatrixPageRequest::new(None, None, Some(Failed)).unwrap_or_else(|_| unreachable!());
    let filtered = paginate_matrix(&matrix, &failed, true);
    assert_eq!(filtered.matched_rows, 1);
    assert_eq!(filtered.limit, DEFAULT_MATRIX_PAGE_SIZE);
    for bad in [Some(0), Some(MAX_MATRIX_PAGE_SIZE + 1)] {
        assert_eq!(
            MatrixPageRequest::new(bad, None, None),
            Err(ProjectionError::InvalidPageSize)
        );
    }
    assert_eq!(
        MatrixPageRequest::new(None, Some("bad cursor"), None),
        Err(ProjectionError::InvalidCursor)
    );
    let large: Vec<AttributeRow> = (0..2_000)
        .map(|index| AttributeRow {
            attribute: format!("attr-{index:05}"),
            status: Succeeded,
        })
        .collect();
    let max = MatrixPageRequest::new(Some(MAX_MATRIX_PAGE_SIZE), None, None)
        .unwrap_or_else(|_| unreachable!());
    let page = paginate_matrix(&large, &max, true);
    assert_eq!(page.rows.len(), MAX_MATRIX_PAGE_SIZE);
    assert_eq!(page.aggregate, CommitState::Success);
    assert_eq!(
        AttributeStatus::parse("dependency_failed"),
        Some(DependencyFailed)
    );
    assert_eq!(AttributeStatus::parse("bogus"), None);
}

#[test]
fn badges_deny_private_and_unknown_repositories_without_leaking_state() {
    use RepoVisibility::*;
    let anonymous_private = decide_badge_access(Some(Private), ViewerAccess::Anonymous);
    assert_eq!(anonymous_private, BadgeAuthDecision::NotFound);
    assert_eq!(anonymous_private.http_status(), 404);
    assert_eq!(
        anonymous_private.cache_control(),
        BADGE_DENIED_CACHE_CONTROL
    );
    // Unknown and private repositories are indistinguishable.
    assert_eq!(
        decide_badge_access(None, ViewerAccess::Anonymous),
        anonymous_private
    );
    let invalid = decide_badge_access(Some(Public), ViewerAccess::InvalidCredentials);
    assert_eq!(invalid.http_status(), 401);
    assert_eq!(invalid.cache_control(), BADGE_DENIED_CACHE_CONTROL);
    let public = decide_badge_access(Some(Public), ViewerAccess::Anonymous);
    assert_eq!(public.cache_control(), BADGE_PUBLIC_CACHE_CONTROL);
    let private = decide_badge_access(Some(Private), ViewerAccess::Authorized);
    assert_eq!(private.http_status(), 200);
    assert_eq!(private.cache_control(), BADGE_PRIVATE_CACHE_CONTROL);
    assert_eq!(Public.restrict(Private), Private);
    assert_eq!(Public.restrict(Public), Public);
}

#[test]
fn badge_rendering_is_deterministic_escaped_and_bounded() {
    let escaped = render_badge_svg("<script>&'\"", BadgeStatus::Failing);
    assert!(escaped.contains("&lt;script&gt;&amp;&apos;&quot;: failing"));
    assert!(!escaped.contains("<script>"));
    let long = "x".repeat(MAX_BADGE_LABEL_CHARS + 10);
    assert!(
        render_badge_svg(&long, BadgeStatus::Passing).contains(&format!(
            "<title>{}: passing</title>",
            "x".repeat(MAX_BADGE_LABEL_CHARS)
        ))
    );
    for status in [
        BadgeStatus::Passing,
        BadgeStatus::Failing,
        BadgeStatus::Pending,
        BadgeStatus::Running,
        BadgeStatus::Unknown,
    ] {
        assert_eq!(
            render_badge_svg("a/b", status),
            render_badge_svg("a/b", status)
        );
        assert!(render_badge_svg("a/b", status).contains(status.color()));
    }
    let running = summarize(&rows(&[("a", AttributeStatus::Running)]));
    assert_eq!(
        BadgeStatus::from_aggregate(CommitState::Pending, &running),
        BadgeStatus::Running
    );
    let queued = summarize(&rows(&[("a", AttributeStatus::Queued)]));
    assert_eq!(
        BadgeStatus::from_aggregate(CommitState::Pending, &queued),
        BadgeStatus::Pending
    );
    assert_eq!(
        BadgeStatus::from_aggregate(CommitState::Error, &queued),
        BadgeStatus::Failing
    );
}
