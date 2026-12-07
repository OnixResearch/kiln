//! Command handlers split out of `apply`; each returns the notification to emit.
use super::*;

pub(super) fn publish(
    state: &mut ReviewState,
    actor: &str,
    facts: &Facts,
    change: String,
    expected_revision: String,
    draft_ids: Vec<String>,
    vote: Option<VoteValue>,
) -> ReviewResult<Option<(String, &'static str)>> {
    let current = get(state, &change, &expected_revision)?;
    open(current)?;
    if draft_ids.is_empty() && vote.is_none() {
        return fail(
            "empty_publication",
            "publication must contain drafts or a vote",
        );
    }
    if draft_ids.iter().collect::<BTreeSet<_>>().len() != draft_ids.len() {
        return fail("duplicate_draft", "publication repeats a draft");
    }
    if vote.is_some() {
        voter(current, actor, facts)?;
    }
    for id in &draft_ids {
        let Some(draft) = state
            .drafts
            .get(actor)
            .and_then(|drafts| drafts.iter().find(|draft| &draft.id == id))
        else {
            return fail("not_found", "private draft does not exist");
        };
        if draft.change != change {
            return fail("invalid_draft", "draft belongs to a different change");
        }
        anchor_valid(current, &draft.anchor, facts)?;
        if let Some(thread) = &draft.thread
            && !current
                .threads
                .iter()
                .any(|item| &item.id == thread && item.anchor == draft.anchor)
        {
            return fail(
                "invalid_thread",
                "reply draft thread or anchor no longer matches",
            );
        }
    }
    let drafts = state.drafts.entry(actor.into()).or_default();
    let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
        code: "invalid_state".into(),
        message: "validated change".into(),
    })?;
    for id in draft_ids {
        let Some(index) = drafts.iter().position(|draft| draft.id == id) else {
            return fail("invalid_state", "validated private draft is missing");
        };
        // Position comes from this exact vector with no intervening mutation.
        let draft = drafts.remove(index);
        let comment = Comment {
            id: draft.id.clone(),
            author: actor.into(),
            body: draft.body,
            created_ms: facts.now_ms,
        };
        if let Some(thread_id) = draft.thread {
            current
                .threads
                .iter_mut()
                .find(|thread| thread.id == thread_id)
                .ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated thread".into(),
                })?
                .comments
                .push(comment);
        } else {
            current.threads.push(Thread {
                id: draft.id,
                anchor: draft.anchor,
                blocking: draft.blocking,
                resolved: false,
                resolved_revision: None,
                comments: alloc::vec![comment],
            });
        }
    }
    if let Some(value) = vote {
        set_vote(current, actor, value, facts.now_ms)?;
    }
    current.candidate = None;
    handoff_attention(current, actor);
    Ok(Some((change, "review_published")))
}

pub(super) fn prepare_submit(
    state: &mut ReviewState,
    actor: &str,
    facts: &Facts,
    change: String,
    expected_revision: String,
    candidate_id: String,
) -> ReviewResult<Option<(String, &'static str)>> {
    let current = get(state, &change, &expected_revision)?;
    if !facts
        .policy
        .as_ref()
        .is_some_and(|policy| policy.submitters.contains(actor))
    {
        return fail("forbidden", "principal is not an explicit policy submitter");
    }
    fresh(state, &candidate_id)?;
    if candidate_id == facts.event_id {
        return fail(
            "duplicate_identity",
            "candidate and event identities must differ",
        );
    }
    let checks = checklist(state, &change, facts)?;
    if !checks.ready {
        return fail("submit_blocked", "submit checklist is not satisfied");
    }
    let source = facts.source.as_ref().ok_or_else(|| ReviewError {
        code: "invalid_state".into(),
        message: "checklist admitted source".into(),
    })?;
    let policy = facts.policy.as_ref().ok_or_else(|| ReviewError {
        code: "invalid_state".into(),
        message: "checklist admitted policy".into(),
    })?;
    let candidate = Candidate {
        id: candidate_id.clone(),
        revision: expected_revision,
        commit: facts.integration.as_ref().map_or_else(
            || current.current().map(|revision| revision.commit.clone()),
            |integration| Ok(integration.candidate_commit.clone()),
        )?,
        target_ref: current.target_ref.clone(),
        target: source.current_target.clone(),
        target_is_ancestor: facts
            .integration
            .as_ref()
            .map_or(source.target_is_ancestor, |integration| {
                integration.target_is_ancestor
            }),
        dependencies: current.dependencies.clone(),
        policy_id: policy.id.clone(),
        ci_run: checks.ci_run,
        prepared_by: actor.into(),
        integration: facts.integration.clone(),
    };
    state.used_ids.insert(candidate_id);
    state
        .changes
        .get_mut(&change)
        .ok_or_else(|| ReviewError {
            code: "invalid_state".into(),
            message: "validated change".into(),
        })?
        .candidate = Some(candidate);
    Ok(None)
}

pub(super) fn record_maintenance(
    state: &mut ReviewState,
    actor: &str,
    facts: &Facts,
    change: String,
    expected_revision: String,
    outcome: MaintenanceOutcome,
) -> ReviewResult<Option<(String, &'static str)>> {
    let current = get(state, &change, &expected_revision)?;
    owner(current, actor)?;
    fresh(state, &outcome.operation_id)?;
    if outcome.actor != actor
        || !current
            .revisions
            .iter()
            .any(|revision| revision.id == outcome.source_revision)
        || outcome.created_ms != facts.now_ms
        || outcome.operation_id == facts.event_id
    {
        return fail(
            "invalid_maintenance",
            "maintenance outcome must bind actor, historical source revision, event and operation",
        );
    }
    let result = get(state, &outcome.result_change, &outcome.result_revision)?;
    if result.current()?.commit != outcome.result_commit
        || result.owner != actor
        || result.state != ChangeStatus::Open
        || result.repository != current.repository
        || result.project != current.project
    {
        return fail(
            "invalid_maintenance",
            "maintenance must produce a registered open exact review revision",
        );
    }
    match outcome.kind {
        MaintenanceKind::Rebase => {
            if outcome.result_change != change
                || outcome.result_revision != expected_revision
                || outcome.source_revision == expected_revision
                || current
                    .revisions
                    .iter()
                    .rev()
                    .nth(1)
                    .is_none_or(|revision| revision.id != outcome.source_revision)
            {
                return fail(
                    "invalid_maintenance",
                    "rebase must register the immediate new revision on the same change",
                );
            }
        }
        MaintenanceKind::Revert => {
            if current.state != ChangeStatus::Submitted
                || outcome.source_revision != expected_revision
                || outcome.result_change == change
                || result.target_ref != current.target_ref
            {
                return fail(
                    "invalid_maintenance",
                    "revert creates a separate review on the submitted change target",
                );
            }
        }
        MaintenanceKind::CherryPick => {
            if outcome.source_revision != expected_revision
                || outcome.result_change == change
                || result.target_ref == current.target_ref
            {
                return fail(
                    "invalid_maintenance",
                    "cherry-pick creates a separate review on another target",
                );
            }
        }
    }
    state.used_ids.insert(outcome.operation_id.clone());
    state
        .changes
        .get_mut(&change)
        .ok_or_else(|| ReviewError {
            code: "invalid_state".into(),
            message: "validated change".into(),
        })?
        .maintenance
        .push(outcome);
    Ok(Some((change, "maintenance_registered")))
}
