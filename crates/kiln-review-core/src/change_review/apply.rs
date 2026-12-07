//! Atomic command application and notification fan-out.
use super::*;

use super::commands;

pub(super) fn notify(
    state: &mut ReviewState,
    change_id: &str,
    actor: &str,
    kind: &str,
    facts: &Facts,
) {
    let Some(change) = state.changes.get(change_id) else {
        return;
    };
    let mut recipients: BTreeSet<_> = change.reviewers.keys().cloned().collect();
    recipients.insert(change.owner.clone());
    recipients.extend(change.attention.iter().cloned());
    recipients.remove(actor);
    let Ok(revision) = change.current() else {
        return;
    };
    let revision = revision.id.clone();
    for recipient in recipients {
        state
            .inbox
            .entry(recipient)
            .or_default()
            .push(Notification {
                id: facts.event_id.clone(),
                change: change_id.into(),
                revision: revision.clone(),
                actor: actor.into(),
                kind: kind.into(),
                created_ms: facts.now_ms,
                read: false,
            });
    }
}

/// Atomically applies one admitted command. Failure does not modify state. The
/// shell must persist the result before effects and never serialize state to clients.
pub fn apply(
    state: &mut ReviewState,
    actor: &str,
    command: Command,
    facts: &Facts,
) -> ReviewResult<()> {
    if actor.trim().is_empty() {
        return fail("unauthenticated", "an attributable principal is required");
    }
    fresh(state, &facts.event_id)?;
    let notification: Option<(String, &str)>;
    match command {
        Command::Create {
            id,
            project,
            repository,
            target_ref,
            title,
            description,
            wip,
            mut revision,
        } => {
            revision.submitted_by = facts.agents.contains(actor).then(|| AttestedSubmission {
                principal: actor.into(),
                agent: facts.agent_identities.get(actor).cloned(),
            });
            fresh(state, &id)?;
            body_valid(&title)?;
            if project.is_empty()
                || repository.is_empty()
                || target_ref.is_empty()
                || id == revision.id
                || id == facts.event_id
                || revision.id == facts.event_id
            {
                return fail(
                    "invalid_change",
                    "change source and distinct identities are required",
                );
            }
            let mut change = Change {
                id: id.clone(),
                project,
                repository,
                target_ref,
                owner: actor.into(),
                title,
                description,
                state: ChangeStatus::Open,
                wip,
                revisions: Vec::new(),
                reviewers: BTreeMap::new(),
                votes: Vec::new(),
                threads: Vec::new(),
                reviewed: Vec::new(),
                reviewed_hunks: Vec::new(),
                last_viewed: BTreeMap::new(),
                attention: BTreeSet::new(),
                dependencies: Vec::new(),
                candidate: None,
                submission: None,
                maintenance: Vec::new(),
                advisory: Vec::new(),
            };
            revision_valid(state, &change, &revision, actor, facts)?;
            let reviewers = automatic_reviewers(&change, &revision, facts)?;
            change.attention.extend(reviewers.iter().cloned());
            change.reviewers.extend(
                reviewers
                    .into_iter()
                    .map(|actor| (actor, ReviewerRole::Reviewer)),
            );
            state.used_ids.insert(revision.id.clone());
            change.revisions.push(revision);
            state.used_ids.insert(id.clone());
            state.changes.insert(id.clone(), change);
            notification = Some((id, "review_requested"));
        }
        Command::Upload {
            change,
            expected_revision,
            mut revision,
        } => {
            revision.submitted_by = facts.agents.contains(actor).then(|| AttestedSubmission {
                principal: actor.into(),
                agent: facts.agent_identities.get(actor).cloned(),
            });
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            revision_valid(state, current, &revision, actor, facts)?;
            let reviewers = automatic_reviewers(current, &revision, facts)?;
            if revision.id == facts.event_id {
                return fail(
                    "duplicate_identity",
                    "revision and event identities must differ",
                );
            }
            state.used_ids.insert(revision.id.clone());
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            let new_revision = revision.id.clone();
            current.revisions.push(revision);
            current.reviewers.extend(
                reviewers
                    .into_iter()
                    .map(|actor| (actor, ReviewerRole::Reviewer)),
            );
            // Legacy file markers keep their meaning on their own revision only.
            current.reviewed.clear();
            carry_forward(current, &expected_revision, &new_revision, facts);
            current.candidate = None;
            current.attention = current
                .reviewers
                .iter()
                .filter(|(_, role)| **role == ReviewerRole::Reviewer)
                .map(|(actor, _)| actor.clone())
                .collect();
            notification = Some((change, "revision_uploaded"));
        }
        Command::Edit {
            change,
            expected_revision,
            title,
            description,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            body_valid(&title)?;
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.title = title;
            current.description = description;
            current.candidate = None;
            notification = Some((change, "metadata_updated"));
        }
        Command::SetWip {
            change,
            expected_revision,
            wip,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.wip = wip;
            current.candidate = None;
            if !wip {
                current.attention.extend(
                    current
                        .reviewers
                        .iter()
                        .filter(|(_, role)| **role == ReviewerRole::Reviewer)
                        .map(|(actor, _)| actor.clone()),
                );
            }
            notification = Some((change, "readiness_changed"));
        }
        Command::Abandon {
            change,
            expected_revision,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.state = ChangeStatus::Abandoned;
            current.candidate = None;
            current.attention.clear();
            notification = Some((change, "abandoned"));
        }
        Command::Restore {
            change,
            expected_revision,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            if current.state != ChangeStatus::Abandoned {
                return fail(
                    "invalid_transition",
                    "only abandoned changes can be restored",
                );
            }
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.state = ChangeStatus::Open;
            current.candidate = None;
            notification = Some((change, "restored"));
        }
        Command::SetReviewer {
            change,
            expected_revision,
            principal,
            role,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            if principal.trim().is_empty() || principal == current.owner {
                return fail(
                    "invalid_reviewer",
                    "review role needs a non-author principal",
                );
            }
            if role == Some(ReviewerRole::Reviewer)
                && !facts
                    .policy
                    .as_ref()
                    .is_some_and(|policy| policy.eligible_reviewers.contains(&principal))
            {
                return fail(
                    "ineligible_reviewer",
                    "reviewer is not eligible in the explicit policy",
                );
            }
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            match role {
                Some(role) => {
                    current.reviewers.insert(principal.clone(), role);
                }
                None => {
                    current.reviewers.remove(&principal);
                }
            }
            current.votes.retain(|vote| vote.actor != principal);
            current.attention.remove(&principal);
            if role == Some(ReviewerRole::Reviewer) {
                current.attention.insert(principal);
            }
            current.candidate = None;
            notification = Some((change, "reviewers_changed"));
        }
        Command::Vote {
            change,
            expected_revision,
            value,
        } => {
            let current = get(state, &change, &expected_revision)?;
            voter(current, actor, facts)?;
            set_vote(
                state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated change".into(),
                })?,
                actor,
                value,
                facts.now_ms,
            )?;
            notification = Some((change, "vote"));
        }
        Command::StartThread {
            change,
            expected_revision,
            id,
            comment_id,
            anchor,
            body,
            blocking,
        } => {
            let current = get(state, &change, &expected_revision)?;
            open(current)?;
            anchor_valid(current, &anchor, facts)?;
            body_valid(&body)?;
            fresh(state, &id)?;
            fresh(state, &comment_id)?;
            if id == comment_id || id == facts.event_id || comment_id == facts.event_id {
                return fail(
                    "duplicate_identity",
                    "thread, comment and event identities must differ",
                );
            }
            state.used_ids.insert(id.clone());
            state.used_ids.insert(comment_id.clone());
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.threads.push(Thread {
                id,
                anchor,
                blocking,
                resolved: false,
                resolved_revision: None,
                comments: alloc::vec![Comment {
                    id: comment_id,
                    author: actor.into(),
                    body,
                    created_ms: facts.now_ms
                }],
            });
            handoff_attention(current, actor);
            current.candidate = None;
            notification = Some((change, "thread_started"));
        }
        Command::Reply {
            change,
            expected_revision,
            thread,
            comment_id,
            body,
        } => {
            let current = get(state, &change, &expected_revision)?;
            open(current)?;
            body_valid(&body)?;
            fresh(state, &comment_id)?;
            if !current.threads.iter().any(|item| item.id == thread) {
                return fail("not_found", "thread does not exist");
            }
            if comment_id == facts.event_id {
                return fail(
                    "duplicate_identity",
                    "comment and event identities must differ",
                );
            }
            state.used_ids.insert(comment_id.clone());
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            let thread = current
                .threads
                .iter_mut()
                .find(|item| item.id == thread)
                .ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated thread".into(),
                })?;
            thread.comments.push(Comment {
                id: comment_id,
                author: actor.into(),
                body,
                created_ms: facts.now_ms,
            });
            handoff_attention(current, actor);
            current.candidate = None;
            notification = Some((change, "reply"));
        }
        Command::Resolve {
            change,
            expected_revision,
            thread,
            resolved,
        } => {
            let current = get(state, &change, &expected_revision)?;
            open(current)?;
            let Some(item) = current.threads.iter().find(|item| item.id == thread) else {
                return fail("not_found", "thread does not exist");
            };
            if current.owner != actor
                && item
                    .comments
                    .first()
                    .is_none_or(|comment| comment.author != actor)
            {
                return fail(
                    "forbidden",
                    "only owner or thread author may resolve or reopen",
                );
            }
            let resolved_revision = if resolved {
                Some(current.current()?.id.clone())
            } else {
                None
            };
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            let item = current
                .threads
                .iter_mut()
                .find(|item| item.id == thread)
                .ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated thread".into(),
                })?;
            item.resolved = resolved;
            item.resolved_revision = resolved_revision;
            current.candidate = None;
            notification = Some((change, "thread_resolution"));
        }
        Command::SaveDraft {
            change,
            expected_revision,
            draft,
        } => {
            let current = get(state, &change, &expected_revision)?;
            open(current)?;
            anchor_valid(current, &draft.anchor, facts)?;
            body_valid(&draft.body)?;
            if draft.author != actor || draft.change != change || draft.id == facts.event_id {
                return fail(
                    "invalid_draft",
                    "draft is bound to its author and exact change anchor",
                );
            }
            if let Some(thread) = &draft.thread
                && !current
                    .threads
                    .iter()
                    .any(|item| &item.id == thread && item.anchor == draft.anchor)
            {
                return fail(
                    "invalid_thread",
                    "reply draft anchor must match existing thread",
                );
            }
            let exists = state
                .drafts
                .get(actor)
                .is_some_and(|drafts| drafts.iter().any(|item| item.id == draft.id));
            if !exists {
                fresh(state, &draft.id)?;
            }
            state.used_ids.insert(draft.id.clone());
            let drafts = state.drafts.entry(actor.into()).or_default();
            if let Some(item) = drafts.iter_mut().find(|item| item.id == draft.id) {
                *item = draft;
            } else {
                drafts.push(draft);
            }
            notification = None;
        }
        Command::DeleteDraft { id } => {
            if !state
                .drafts
                .get(actor)
                .is_some_and(|drafts| drafts.iter().any(|draft| draft.id == id))
            {
                return fail("not_found", "private draft does not exist");
            }
            state
                .drafts
                .get_mut(actor)
                .ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated drafts".into(),
                })?
                .retain(|draft| draft.id != id);
            notification = None;
        }
        Command::Publish {
            change,
            expected_revision,
            draft_ids,
            vote,
        } => {
            notification = commands::publish(
                state,
                actor,
                facts,
                change,
                expected_revision,
                draft_ids,
                vote,
            )?;
        }
        // r[impl kiln.review.hunks]
        // File-level "mark all": writes or removes a marker for every hunk fact of the file.
        Command::MarkReviewed {
            change,
            expected_revision,
            file,
            reviewed,
        } => {
            let current = get(state, &change, &expected_revision)?;
            let digests = file_hunks(current, &file, facts)?;
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.reviewed.retain(|marker| {
                !(marker.actor == actor
                    && marker.revision == expected_revision
                    && marker.file == file)
            });
            current.reviewed_hunks.retain(|marker| {
                !(marker.actor == actor
                    && marker.revision == expected_revision
                    && marker.file == file)
            });
            if reviewed {
                for hunk_digest in digests {
                    current.reviewed_hunks.push(ReviewedHunk {
                        actor: actor.into(),
                        revision: expected_revision.clone(),
                        file: file.clone(),
                        hunk_digest,
                    });
                }
                current.last_viewed.insert(actor.into(), expected_revision);
            }
            notification = None;
        }
        Command::MarkHunk {
            change,
            expected_revision,
            file,
            hunk_digest,
            reviewed,
        } => {
            let current = get(state, &change, &expected_revision)?;
            if !file_hunks(current, &file, facts)?.contains(&hunk_digest) {
                return fail("invalid_hunk", "hunk is not in the current revision");
            }
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            let legacy = current.reviewed.iter().position(|marker| {
                marker.actor == actor && marker.revision == expected_revision && marker.file == file
            });
            if let Some(index) = legacy {
                // Unmarking one hunk of a legacy whole-file marker keeps the others viewed.
                current.reviewed.remove(index);
                for other in file_hunks_of(facts, &file) {
                    current.reviewed_hunks.push(ReviewedHunk {
                        actor: actor.into(),
                        revision: expected_revision.clone(),
                        file: file.clone(),
                        hunk_digest: other,
                    });
                }
            }
            current.reviewed_hunks.retain(|marker| {
                !(marker.actor == actor
                    && marker.revision == expected_revision
                    && marker.file == file
                    && marker.hunk_digest == hunk_digest)
            });
            if reviewed {
                current.reviewed_hunks.push(ReviewedHunk {
                    actor: actor.into(),
                    revision: expected_revision.clone(),
                    file,
                    hunk_digest,
                });
                current.last_viewed.insert(actor.into(), expected_revision);
            }
            notification = None;
        }
        Command::SetAttention {
            change,
            expected_revision,
            principal,
            attention,
        } => {
            let current = get(state, &change, &expected_revision)?;
            open(current)?;
            if (actor != current.owner && actor != principal)
                || (principal != current.owner && !current.reviewers.contains_key(&principal))
            {
                return fail(
                    "forbidden",
                    "attention may target only participants and be changed by owner or self",
                );
            }
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            if attention {
                current.attention.insert(principal);
            } else {
                current.attention.remove(&principal);
            }
            notification = Some((change, "attention_changed"));
        }
        Command::SetDependencies {
            change,
            expected_revision,
            dependencies,
        } => {
            let current = get(state, &change, &expected_revision)?;
            owner(current, actor)?;
            open(current)?;
            dependency_valid(state, current, &dependencies)?;
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            current.dependencies = dependencies;
            current.candidate = None;
            notification = Some((change, "dependencies_changed"));
        }
        Command::SaveQuery { query } => {
            body_valid(&query.name)?;
            let exists = state
                .saved_queries
                .get(actor)
                .is_some_and(|queries| queries.iter().any(|saved| saved.id == query.id));
            if !exists {
                fresh(state, &query.id)?;
            }
            if query.id == facts.event_id {
                return fail(
                    "duplicate_identity",
                    "query and event identities must differ",
                );
            }
            state.used_ids.insert(query.id.clone());
            let queries = state.saved_queries.entry(actor.into()).or_default();
            if let Some(saved) = queries.iter_mut().find(|saved| saved.id == query.id) {
                *saved = query;
            } else {
                queries.push(query);
            }
            notification = None;
        }
        Command::DeleteQuery { id } => {
            if !state
                .saved_queries
                .get(actor)
                .is_some_and(|queries| queries.iter().any(|saved| saved.id == id))
            {
                return fail("not_found", "private query does not exist");
            }
            state
                .saved_queries
                .get_mut(actor)
                .ok_or_else(|| ReviewError {
                    code: "invalid_state".into(),
                    message: "validated queries".into(),
                })?
                .retain(|saved| saved.id != id);
            notification = None;
        }
        Command::ReadNotification { id, read } => {
            let Some(item) = state
                .inbox
                .get_mut(actor)
                .and_then(|inbox| inbox.iter_mut().find(|item| item.id == id))
            else {
                return fail("not_found", "principal inbox event does not exist");
            };
            item.read = read;
            notification = None;
        }
        Command::PrepareSubmit {
            change,
            expected_revision,
            candidate_id,
        } => {
            notification = commands::prepare_submit(
                state,
                actor,
                facts,
                change,
                expected_revision,
                candidate_id,
            )?;
        }
        Command::RecordSubmit {
            change,
            expected_revision,
            candidate_id,
            expected_target,
            result_commit,
        } => {
            let current = get(state, &change, &expected_revision)?;
            let Some(candidate) = &current.candidate else {
                return fail("stale_candidate", "no prepared candidate remains");
            };
            let Some(policy) = &facts.policy else {
                return fail("missing_policy", "submission requires explicit policy");
            };
            let Some(source) = &facts.source else {
                return fail(
                    "missing_source",
                    "submission requires exact provider read-back",
                );
            };
            let checks = checklist_at(
                state,
                &change,
                facts,
                Some((&expected_target, candidate.target_is_ancestor)),
            )?;
            if !checks.ready
                || !policy.submitters.contains(actor)
                || candidate.prepared_by != actor
                || candidate.id != candidate_id
                || candidate.revision != expected_revision
                || candidate.commit != result_commit
                || candidate.integration != facts.integration
                || candidate.commit
                    != facts
                        .integration
                        .as_ref()
                        .map_or(current.current()?.commit.as_str(), |integration| {
                            integration.candidate_commit.as_str()
                        })
                || (candidate.integration.is_some() && source.current_target != result_commit)
                || candidate.target != expected_target
                || candidate.target_ref != current.target_ref
                || candidate.dependencies != current.dependencies
                || candidate.policy_id != policy.id
                || candidate.ci_run != checks.ci_run
                || source.current_target.is_empty()
                || !source.target_contains_commit
            {
                return fail(
                    "stale_candidate",
                    "candidate, target, policy, dependencies, CI or exact provider read-back changed",
                );
            }
            let current = state.changes.get_mut(&change).ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated change".into(),
            })?;
            let candidate = current.candidate.take().ok_or_else(|| ReviewError {
                code: "invalid_state".into(),
                message: "validated candidate".into(),
            })?;
            current.submission = Some(SubmitOutcome {
                candidate,
                result_commit,
                submitted_by: actor.into(),
                agent: facts
                    .agents
                    .contains(actor)
                    .then(|| facts.agent_identities.get(actor).cloned())
                    .flatten(),
                submitted_ms: facts.now_ms,
            });
            current.state = ChangeStatus::Submitted;
            current.attention.clear();
            notification = Some((change, "submitted"));
        }
        Command::RecordMaintenance {
            change,
            expected_revision,
            outcome,
        } => {
            notification = commands::record_maintenance(
                state,
                actor,
                facts,
                change,
                expected_revision,
                outcome,
            )?;
        }
        Command::AdvisoryApprove {
            change,
            expected_revision,
        } => {
            advise(state, actor, &change, &expected_revision, true, facts)?;
            notification = None;
        }
        Command::AdvisoryWithdraw {
            change,
            expected_revision,
        } => {
            advise(state, actor, &change, &expected_revision, false, facts)?;
            notification = None;
        }
    }
    state.used_ids.insert(facts.event_id.clone());
    if let Some((change, kind)) = notification {
        notify(state, &change, actor, kind, facts);
    }
    Ok(())
}
