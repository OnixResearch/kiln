//! Shared admission guards: lookup, authority, revision, anchor, vote, advisory and dependency checks.
use super::*;

pub(super) fn get<'a>(
    state: &'a ReviewState,
    id: &str,
    expected: &str,
) -> ReviewResult<&'a Change> {
    let Some(change) = state.changes.get(id) else {
        return fail("not_found", "change does not exist");
    };
    if change.revisions.is_empty() {
        return fail("invalid_history", "change has no immutable revision");
    }
    if change.current()?.id != expected {
        return fail("stale_revision", "expected revision is no longer current");
    }
    Ok(change)
}
pub(super) fn owner(change: &Change, actor: &str) -> ReviewResult<()> {
    if change.owner != actor {
        return fail("forbidden", "only the change owner may perform this action");
    }
    Ok(())
}
pub(super) fn open(change: &Change) -> ReviewResult<()> {
    if change.state != ChangeStatus::Open {
        return fail("closed", "change is not open");
    }
    Ok(())
}
pub(super) fn fresh(state: &ReviewState, id: &str) -> ReviewResult<()> {
    if id.trim().is_empty() || state.used_ids.contains(id) {
        return fail("replayed_identity", "identity is empty or already used");
    }
    Ok(())
}
pub(super) fn body_valid(body: &str) -> ReviewResult<()> {
    if body.trim().is_empty() {
        return fail("empty_body", "text must not be empty");
    }
    Ok(())
}
pub(super) fn integration_matches(
    revision: &Revision,
    target: &str,
    integration: &IntegrationFact,
) -> bool {
    integration.source_commit == revision.commit
        && integration.target_commit == target
        && !integration.candidate_commit.is_empty()
        && integration.source_is_ancestor
        && integration.target_is_ancestor
}

pub(super) fn source_matches(change: &Change, revision: &Revision, facts: &Facts) -> bool {
    facts.source.as_ref().is_some_and(|source| {
        source.immutable
            && source.project == change.project
            && source.repository == change.repository
            && source.target_ref == change.target_ref
            && source.commit == revision.commit
            && source.base == revision.base
    })
}
pub(super) fn revision_valid(
    state: &ReviewState,
    change: &Change,
    revision: &Revision,
    actor: &str,
    facts: &Facts,
) -> ReviewResult<()> {
    fresh(state, &revision.id)?;
    validate_authorship(&revision.authorship)?;
    // r[impl kiln.review.session_traces.scenario.authority] Consistency only, never checklist evidence.
    if let Some(traces) = &revision.session_traces {
        traces.validate_for(&revision.commit)?;
    }
    if facts.agents.contains(actor) && revision.authorship == Authorship::Human {
        return fail(
            "agent_authorship_mismatch",
            "an agent principal cannot submit human-declared authorship",
        );
    }
    if revision.commit.is_empty()
        || revision.base.is_empty()
        || revision.author != actor
        || revision.created_ms != facts.now_ms
        || change.revisions.len().checked_add(1) != Some(revision.number as usize)
        || revision.files.iter().any(|file| file.is_empty())
        || revision.files.iter().collect::<BTreeSet<_>>().len() != revision.files.len()
        || change
            .revisions
            .iter()
            .any(|old| old.commit == revision.commit)
        || !source_matches(change, revision, facts)
    {
        return fail(
            "invalid_revision",
            "revision must be unique, sequential, immutable, and exactly source-bound",
        );
    }
    Ok(())
}
pub(super) fn anchor_valid(change: &Change, anchor: &Anchor, facts: &Facts) -> ReviewResult<()> {
    let revision = change
        .revisions
        .iter()
        .find(|revision| revision.id == anchor.revision);
    let comparison_valid = revision.is_some_and(|revision| {
        anchor.base_commit == revision.base
            || change
                .revisions
                .iter()
                .any(|old| old.number < revision.number && old.commit == anchor.base_commit)
    });
    if anchor.start_line == 0
        || anchor.end_line < anchor.start_line
        || anchor.file.is_empty()
        || !comparison_valid
        || !facts.anchors.contains(anchor)
    {
        return fail(
            "invalid_anchor",
            "anchor is not an admitted exact revision/comparison/path/range",
        );
    }
    Ok(())
}
pub(super) fn voter(change: &Change, actor: &str, facts: &Facts) -> ReviewResult<()> {
    open(change)?;
    if actor == change.owner
        || actor == change.current()?.author
        || change.reviewers.get(actor) != Some(&ReviewerRole::Reviewer)
        || !facts.policy.as_ref().is_some_and(|policy| {
            validate_policy(policy).is_ok() && policy.eligible_reviewers.contains(actor)
        })
    {
        return fail(
            "ineligible_vote",
            "votes require an eligible requested non-author reviewer",
        );
    }
    Ok(())
}
/// Advisory approvals of the change's current revision.
pub fn current_advisory(change: &Change) -> impl Iterator<Item = &AdvisoryApproval> {
    let current = change.revisions.last().map(|revision| revision.id.as_str());
    change
        .advisory
        .iter()
        .filter(move |advice| Some(advice.revision.as_str()) == current)
}
/// The owner and every revision author may not advise on their own change.
// r[impl kiln.review.advisory.scenario.forbidden]
pub(super) fn advisory_admissible(change: &Change, actor: &str) -> ReviewResult<()> {
    open(change)?;
    if actor == change.owner
        || change
            .revisions
            .iter()
            .any(|revision| revision.author == actor)
    {
        return fail(
            "advisory_forbidden",
            "owners and authors may not advise on their own change",
        );
    }
    Ok(())
}
/// Record or withdraw one advisory approval of the exact current revision.
/// Touches no vote, attention, candidate, reviewer or inbox state, so no
/// checklist item, candidate or delivery recipient can change.
// r[impl kiln.review.advisory.authority]
pub(super) fn advise(
    state: &mut ReviewState,
    actor: &str,
    change_id: &str,
    expected_revision: &str,
    approve: bool,
    facts: &Facts,
) -> ReviewResult<()> {
    let current = get(state, change_id, expected_revision)?;
    advisory_admissible(current, actor)?;
    let held = current_advisory(current).any(|advice| advice.actor == actor);
    if !approve && !held {
        return fail(
            "advisory_missing",
            "no advisory approval of the current revision to withdraw",
        );
    }
    if approve && !held && current_advisory(current).count() >= MAX_ADVISORY_PER_REVISION {
        return fail(
            "advisory_bound",
            "advisory approvals of this revision exceed their named bound",
        );
    }
    let change = state
        .changes
        .get_mut(change_id)
        .ok_or_else(|| ReviewError {
            code: "invalid_state".into(),
            message: "validated change".into(),
        })?;
    change
        .advisory
        .retain(|advice| advice.actor != actor || advice.revision != expected_revision);
    if approve {
        change.advisory.push(AdvisoryApproval {
            actor: actor.into(),
            revision: expected_revision.into(),
            created_ms: facts.now_ms,
        });
    }
    Ok(())
}
pub(super) fn handoff_attention(change: &mut Change, actor: &str) {
    change.attention.remove(actor);
    if actor == change.owner {
        change.attention.extend(
            change
                .reviewers
                .iter()
                .filter(|(_, role)| **role == ReviewerRole::Reviewer)
                .map(|(principal, _)| principal.clone()),
        );
    } else {
        change.attention.insert(change.owner.clone());
    }
}
pub(super) fn set_vote(
    change: &mut Change,
    actor: &str,
    value: VoteValue,
    now_ms: i64,
) -> ReviewResult<()> {
    let revision = change.current()?.id.clone();
    change
        .votes
        .retain(|vote| vote.actor != actor || vote.revision != revision);
    change.votes.push(Vote {
        actor: actor.into(),
        revision,
        value,
        created_ms: now_ms,
    });
    change.attention.remove(actor);
    change.attention.insert(change.owner.clone());
    change.candidate = None;
    Ok(())
}
pub(super) fn dependency_valid(
    state: &ReviewState,
    change: &Change,
    dependencies: &[Dependency],
) -> ReviewResult<()> {
    let mut seen = BTreeSet::new();
    for dependency in dependencies {
        if dependency.change == change.id || !seen.insert(&dependency.change) {
            return fail("dependency_cycle", "self or duplicate dependency");
        }
        let dep = get(state, &dependency.change, &dependency.revision)?;
        if dep.state == ChangeStatus::Abandoned
            || dep.repository != change.repository
            || dep.project != change.project
            || dep.target_ref != change.target_ref
        {
            return fail(
                "invalid_dependency",
                "dependency must share project, repository, and target and not be abandoned",
            );
        }
        let mut pending = alloc::vec![dep.id.as_str()];
        let mut visited = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id == change.id {
                return fail("dependency_cycle", "dependency introduces a cycle");
            }
            if visited.insert(id)
                && let Some(node) = state.changes.get(id)
            {
                pending.extend(node.dependencies.iter().map(|edge| edge.change.as_str()));
            }
        }
    }
    Ok(())
}
