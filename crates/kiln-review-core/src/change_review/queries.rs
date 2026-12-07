//! Principal-scoped projections, hunk-marker lookups and search.
use super::*;

pub fn project<'a>(state: &'a ReviewState, actor: &str) -> Projection<'a> {
    Projection {
        drafts: state
            .drafts
            .get(actor)
            .map(Vec::as_slice)
            .unwrap_or_default(),
        saved_queries: state
            .saved_queries
            .get(actor)
            .map(Vec::as_slice)
            .unwrap_or_default(),
        inbox: state
            .inbox
            .get(actor)
            .map(Vec::as_slice)
            .unwrap_or_default(),
    }
}

/// Actor-owned file preferences; public shells must not serialize another
/// principal's rows from the persistence-oriented `Change.reviewed` collection.
pub fn reviewed<'a>(change: &'a Change, actor: &'a str) -> impl Iterator<Item = &'a ReviewedFile> {
    change
        .reviewed
        .iter()
        .filter(move |marker| marker.actor == actor)
}

/// Actor-owned hunk preferences, filtered like [`reviewed`].
pub fn reviewed_hunks<'a>(
    change: &'a Change,
    actor: &'a str,
) -> impl Iterator<Item = &'a ReviewedHunk> {
    change
        .reviewed_hunks
        .iter()
        .filter(move |marker| marker.actor == actor)
}

/// Whether `actor` viewed the hunk `(file, digest)` on `revision`: an exact hunk
/// marker, or a legacy file marker, which keeps its meaning on its own revision.
#[must_use]
pub fn hunk_viewed(change: &Change, actor: &str, revision: &str, file: &str, digest: &str) -> bool {
    change
        .reviewed
        .iter()
        .any(|marker| marker.actor == actor && marker.revision == revision && marker.file == file)
        || change.reviewed_hunks.iter().any(|marker| {
            marker.actor == actor
                && marker.revision == revision
                && marker.file == file
                && marker.hunk_digest == digest
        })
}

pub(super) fn file_hunks_of<'a>(
    facts: &'a Facts,
    file: &'a str,
) -> impl Iterator<Item = String> + 'a {
    facts
        .hunks
        .iter()
        .flatten()
        .filter(move |hunk| hunk.file == file)
        .map(|hunk| hunk.digest.clone())
}

/// Digests of `file` in the current revision; fails closed without hunk facts.
pub(super) fn file_hunks(
    change: &Change,
    file: &str,
    facts: &Facts,
) -> ReviewResult<BTreeSet<String>> {
    if !change.current()?.files.iter().any(|path| path == file) {
        return fail("invalid_file", "file is not in the current revision");
    }
    if facts.hunks.is_none() {
        return fail(
            "hunks_unavailable",
            "current revision hunks were not observed",
        );
    }
    let digests: BTreeSet<String> = file_hunks_of(facts, file).collect();
    if digests.is_empty() {
        return fail("invalid_file", "file has no observed hunks");
    }
    Ok(digests)
}

// r[impl kiln.review.hunks.scenario.carry_forward]
/// Rebind to `next` exactly the markers on `previous` whose normalized hunk is
/// present unchanged in the uploaded revision; drop every other hunk marker.
pub(super) fn carry_forward(change: &mut Change, previous: &str, next: &str, facts: &Facts) {
    let present: BTreeSet<&HunkFact> = facts.hunks.iter().flatten().collect();
    let mut carried: Vec<ReviewedHunk> = Vec::new();
    for marker in core::mem::take(&mut change.reviewed_hunks) {
        let fact = HunkFact {
            file: marker.file,
            digest: marker.hunk_digest,
        };
        if marker.revision == previous && present.contains(&fact) {
            let moved = ReviewedHunk {
                actor: marker.actor,
                revision: next.into(),
                file: fact.file,
                hunk_digest: fact.digest,
            };
            if !carried.contains(&moved) {
                carried.push(moved);
            }
        }
    }
    change.reviewed_hunks = carried;
}

// r[impl kiln.review.agent.search.boundary]
pub fn search<'a>(state: &'a ReviewState, actor: &str, query: &SearchQuery) -> Vec<&'a Change> {
    let text = query.text.to_lowercase();
    state
        .changes
        .values()
        .filter(|change| {
            let Ok(revision) = change.current() else {
                return false;
            };
            if query.status.is_some_and(|status| status != change.state) {
                return false;
            }
            if query
                .advisory
                .is_some_and(|wanted| wanted != current_advisory(change).next().is_some())
            {
                return false;
            }
            // r[impl kiln.review.agent.search.scenario.unattested]
            if query
                .agent
                .is_some_and(|wanted| wanted != revision.submitted_by.is_some())
            {
                return false;
            }
            if let Some(harness) = &query.agent_harness
                && revision
                    .submitted_by
                    .as_ref()
                    .and_then(|submission| submission.agent.as_ref())
                    .is_none_or(|agent| &agent.harness != harness)
            {
                return false;
            }
            if let Some(model) = &query.agent_model
                && revision
                    .submitted_by
                    .as_ref()
                    .and_then(|submission| submission.agent.as_ref())
                    .and_then(|agent| agent.model.as_ref())
                    .is_none_or(|declared| declared != model)
            {
                return false;
            }
            if !text.is_empty()
                && !change.title.to_lowercase().contains(&text)
                && !change.description.to_lowercase().contains(&text)
                && !change.id.contains(&text)
            {
                return false;
            }
            match query.kind {
                SearchKind::All => true,
                SearchKind::AwaitingReview => {
                    change.state == ChangeStatus::Open
                        && !change.wip
                        && change.reviewers.get(actor) == Some(&ReviewerRole::Reviewer)
                        && (change.attention.contains(actor)
                            || !change.votes.iter().any(|v| {
                                v.actor == actor
                                    && v.revision == revision.id
                                    && v.value != VoteValue::Abstain
                            }))
                }
                SearchKind::OwnedNeedsRevision => {
                    change.owner == actor
                        && change.state == ChangeStatus::Open
                        && change.votes.iter().any(|v| {
                            v.revision == revision.id
                                && matches!(v.value, VoteValue::NeedsRevision | VoteValue::Veto)
                        })
                }
                SearchKind::Unresolved => change.threads.iter().any(|thread| !thread.resolved),
            }
        })
        .collect()
}
