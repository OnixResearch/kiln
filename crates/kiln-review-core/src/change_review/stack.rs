//! Dependency stacks, candidate admission and the submit checklist.
use super::*;

/// Dependency-first deterministic stack, including the selected change last.
/// Shared prerequisites appear once; every edge must bind the current revision.
pub fn stack<'a>(state: &'a ReviewState, change_id: &str) -> ReviewResult<Vec<&'a Change>> {
    let Some(root) = state.changes.get(change_id) else {
        return fail("not_found", "change does not exist");
    };
    root.current()?;
    let mut pending = alloc::vec![(root, false)];
    let mut active = BTreeSet::new();
    let mut finished = BTreeSet::new();
    let mut ordered = Vec::new();
    while let Some((change, exit)) = pending.pop() {
        if exit {
            active.remove(change.id.as_str());
            finished.insert(change.id.as_str());
            ordered.push(change);
        } else if !finished.contains(change.id.as_str()) {
            if !active.insert(change.id.as_str()) {
                return fail("dependency_cycle", "dependency graph contains a cycle");
            }
            pending.push((change, true));
            for edge in change.dependencies.iter().rev() {
                let dependency = get(state, &edge.change, &edge.revision)?;
                if dependency.state == ChangeStatus::Abandoned
                    || dependency.project != root.project
                    || dependency.repository != root.repository
                    || dependency.target_ref != root.target_ref
                {
                    return fail(
                        "invalid_dependency",
                        "stack dependency is not in the same admitted target",
                    );
                }
                pending.push((dependency, false));
            }
        }
    }
    Ok(ordered)
}

/// Re-admits prepared authority immediately before provider effects. A moved
/// target, policy, dependency, vote, thread or CI observation requires preparation
/// of a fresh candidate; a post-effect read-back is not a substitute for this step.
pub fn validate_candidate(
    state: &ReviewState,
    change_id: &str,
    expected_revision: &str,
    candidate_id: &str,
    actor: &str,
    facts: &Facts,
) -> ReviewResult<()> {
    let change = get(state, change_id, expected_revision)?;
    let Some(candidate) = &change.candidate else {
        return fail("stale_candidate", "no prepared candidate remains");
    };
    let Some(policy) = &facts.policy else {
        return fail("missing_policy", "submission requires explicit policy");
    };
    let Some(source) = &facts.source else {
        return fail(
            "missing_source",
            "submission requires fresh target observation",
        );
    };
    let checks = checklist(state, change_id, facts)?;
    if !checks.ready
        || !policy.submitters.contains(actor)
        || candidate.prepared_by != actor
        || candidate.id != candidate_id
        || candidate.revision != expected_revision
        || candidate.commit
            != facts
                .integration
                .as_ref()
                .map_or(change.current()?.commit.as_str(), |integration| {
                    integration.candidate_commit.as_str()
                })
        || candidate.integration != facts.integration
        || candidate.target_ref != change.target_ref
        || candidate.target != source.current_target
        || candidate.target_is_ancestor
            != facts
                .integration
                .as_ref()
                .map_or(source.target_is_ancestor, |integration| {
                    integration.target_is_ancestor
                })
        || candidate.dependencies != change.dependencies
        || candidate.policy_id != policy.id
        || candidate.ci_run != checks.ci_run
    {
        return fail(
            "stale_candidate",
            "prepared authority no longer matches the exact current checklist and target",
        );
    }
    Ok(())
}

pub fn checklist(state: &ReviewState, change_id: &str, facts: &Facts) -> ReviewResult<Checklist> {
    checklist_at(state, change_id, facts, None)
}
// r[impl kiln.review.evidence.project_ci.authority]
pub(super) fn checklist_at(
    state: &ReviewState,
    change_id: &str,
    facts: &Facts,
    target: Option<(&str, bool)>,
) -> ReviewResult<Checklist> {
    let Some(change) = state.changes.get(change_id) else {
        return fail("not_found", "change does not exist");
    };
    if change.revisions.is_empty() {
        return fail("invalid_history", "change has no revision");
    }
    let revision = change.current()?;
    let policy = facts.policy.as_ref();
    let policy_valid = policy.is_some_and(|policy| validate_policy(policy).is_ok());
    let eligible = |vote: &&Vote| {
        vote.revision == revision.id
            && vote.actor != change.owner
            && vote.actor != revision.author
            && change.reviewers.get(&vote.actor) == Some(&ReviewerRole::Reviewer)
            && policy.is_some_and(|p| p.eligible_reviewers.contains(&vote.actor))
    };
    let agent_votes_bind = policy.is_some_and(|policy| policy.agent_votes == AgentVotes::Binding);
    let agent_actor = |actor: &str| facts.agents.contains(actor);
    let blocking_vetoes = change.votes.iter().filter(eligible).any(|vote| {
        (agent_votes_bind || !agent_actor(&vote.actor))
            && matches!(vote.value, VoteValue::Veto | VoteValue::NeedsRevision)
    });
    let blocking_thread = |thread: &Thread| {
        thread.blocking
            && !thread.resolved
            && (agent_votes_bind
                || thread
                    .comments
                    .first()
                    .is_none_or(|comment| !agent_actor(&comment.author)))
    };
    let advisory = if agent_votes_bind {
        Vec::new()
    } else {
        let mut items = Vec::new();
        for vote in change.votes.iter().filter(eligible) {
            if !agent_actor(&vote.actor) {
                continue;
            }
            let value = match vote.value {
                VoteValue::Veto => "veto",
                VoteValue::NeedsRevision => "needs_revision",
                VoteValue::Approve | VoteValue::Abstain => continue,
            };
            items.push(AdvisoryItem {
                key: "agent_veto".into(),
                detail: format!("{} cast {value} on the current revision", vote.actor),
            });
        }
        for thread in &change.threads {
            if !thread.blocking || thread.resolved {
                continue;
            }
            let Some(comment) = thread.comments.first() else {
                continue;
            };
            if agent_actor(&comment.author) {
                items.push(AdvisoryItem {
                    key: "agent_thread".into(),
                    detail: format!("{} opened blocking thread {}", comment.author, thread.id),
                });
            }
        }
        items
    };
    let counts_for_approval =
        |vote: &&Vote| eligible(vote) && (agent_votes_bind || !facts.agents.contains(&vote.actor));
    let approvals = change
        .votes
        .iter()
        .filter(counts_for_approval)
        .filter(|vote| vote.value == VoteValue::Approve)
        .count();
    let ci_commit = facts
        .integration
        .as_ref()
        .map_or(revision.commit.as_str(), |integration| {
            integration.candidate_commit.as_str()
        });
    // r[impl kiln.monorepo.gating]
    // Monorepo reviews require the latest full clean run for the exact commit
    // of every affected project, bound to that project's current scope
    // identity; skipped projects never block and other scopes never satisfy.
    let latest_for = |project: &str, scope: Option<Option<&str>>| {
        facts
            .ci
            .iter()
            .filter(|ci| {
                ci.project == project
                    && ci.repository == change.repository
                    && ci.revision == ci_commit
                    && ci.full_run
                    && ci.clean
                    && !ci.run_id.is_empty()
                    && scope.is_none_or(|scope| ci.scope_identity.as_deref() == scope)
            })
            .max_by_key(|ci| ci.ordinal)
    };
    let (latest, required_ok) = match &facts.ci_required {
        None => {
            let latest = latest_for(&change.project, None);
            (
                latest,
                latest.is_some_and(CiFact::satisfies_required)
                    || (latest.is_none()
                        && optional_ci::waived(policy, &change.project, change, revision, facts)),
            )
        }
        Some(required) => {
            let mut all = true;
            let mut primary = None;
            let mut first = None;
            for requirement in required {
                let latest = latest_for(
                    &requirement.project,
                    Some(requirement.scope_identity.as_deref()),
                );
                // r[impl kiln.triggers.required]
                all &= latest.is_some_and(CiFact::satisfies_required)
                    || (latest.is_none()
                        && optional_ci::waived(
                            policy,
                            &requirement.project,
                            change,
                            revision,
                            facts,
                        ));
                first = first.or(latest);
                if requirement.project == change.project {
                    primary = latest;
                }
            }
            (primary.or(first), all)
        }
    };
    // r[impl kiln.review.checks]
    // A policy's typed checks belong to the review project, including when a
    // monorepo checklist displays another affected project's fallback run.
    let typed_ci = latest.filter(|ci| ci.project == change.project);
    let checks_ok = policy.is_none_or(|policy| {
        policy.required_checks.is_empty()
            || typed_ci.is_some_and(|ci| {
                ci.terminal
                    && ci.satisfies_required()
                    && policy.required_checks.iter().all(|requirement| {
                        ci.checks.iter().any(|check| {
                            check.kind == requirement.kind
                                && check.outcome == "pass"
                                && requirement
                                    .name
                                    .as_deref()
                                    .is_none_or(|name| check.name == name)
                        })
                    })
            })
    });
    let ci_ok = policy.is_some_and(|p| !p.require_ci || (required_ok && checks_ok));
    let dependencies_ok = dependency_valid(state, change, &change.dependencies).is_ok()
        && change.dependencies.iter().all(|dep| {
            state.changes.get(&dep.change).is_some_and(|node| {
                node.state == ChangeStatus::Submitted
                    && node.current().is_ok_and(|revision| {
                        revision.id == dep.revision
                            && facts.source.as_ref().is_some_and(|source| {
                                source.target_ancestors.contains(&revision.commit)
                            })
                    })
            })
        });
    let source_ok = source_matches(change, revision, facts)
        && facts.source.as_ref().is_some_and(|source| {
            let (target, target_is_ancestor) =
                target.unwrap_or((&source.current_target, source.target_is_ancestor));
            if let Some(integration) = &facts.integration {
                integration_matches(revision, target, integration)
            } else {
                target_is_ancestor
                    && (target == revision.base
                        || change.dependencies.iter().any(|edge| {
                            state.changes.get(&edge.change).is_some_and(|dependency| {
                                dependency.state == ChangeStatus::Submitted
                                    && dependency.current().is_ok_and(|current| {
                                        current.id == edge.revision && current.commit == target
                                    })
                            })
                        }))
            }
        });
    let mut items = Vec::new();
    for (key, satisfied, detail) in [
        ("policy", policy_valid, "explicit nonzero review policy"),
        ("open", change.state == ChangeStatus::Open, "change is open"),
        ("ready", !change.wip, "work in progress is disabled"),
        (
            "approvals",
            policy.is_some_and(|p| approvals >= p.minimum_approvals as usize),
            "eligible non-author current-revision approvals",
        ),
        (
            "vetoes",
            !blocking_vetoes,
            "no current veto or needs-revision vote",
        ),
        (
            "threads",
            !change.threads.iter().any(blocking_thread),
            "all blocking threads are resolved, including historical anchors",
        ),
        (
            "dependencies",
            dependencies_ok,
            "dependencies are current and submitted",
        ),
        (
            "source_target",
            source_ok,
            "immutable reviewed source and exact target, or proven source-and-target integration candidate",
        ),
        (
            "ci",
            ci_ok,
            if policy.is_some_and(|policy| !policy.require_ci) {
                "CI is not required by this policy; no successful run is inferred"
            } else {
                "latest full clean CI for the exact submitted commit satisfies policy"
            },
        ),
    ] {
        items.push(ChecklistItem {
            key: key.into(),
            satisfied,
            detail: detail.into(),
        });
    }
    if let Some(policy) = policy
        && policy
            .ownership
            .rules
            .iter()
            .any(|rule| applicable(rule, change))
    {
        match ownership_files(change, revision, facts) {
            Err(error) => items.push(ChecklistItem {
                key: "ownership_files".into(),
                satisfied: false,
                detail: error.message,
            }),
            Ok(files) => {
                let class = change_class(&policy.ownership, files);
                for rule in &policy.ownership.rules {
                    if !applicable(rule, change) || !rule_matches(rule, files) {
                        continue;
                    }
                    let approved = change.votes.iter().filter(counts_for_approval).any(|vote| {
                        vote.value == VoteValue::Approve
                            && rule_owners(policy, rule).any(|owner| owner == &vote.actor)
                    });
                    let mode = rule
                        .approval
                        .get(class)
                        .copied()
                        .unwrap_or(OwnershipApprovalMode::OwnerApproval);
                    let approval_required = mode == OwnershipApprovalMode::OwnerApproval;
                    items.push(ChecklistItem {
                            key: alloc::format!("owner:{}", rule.id),
                            satisfied: policy_valid && (!approval_required || approved),
                            detail: alloc::format!(
                                "ownership rule {} for changed paths {:?}, class {}{}: one eligible requested non-author owner from {:?} / teams {:?} {} exact revision {}",
                                rule.id,
                                rule.paths,
                                class,
                                if approval_required {
                                    " requires owner approval;"
                                } else {
                                    " explicitly accepts evidence instead of owner approval;"
                                },
                                rule.owners,
                                rule.teams,
                                if approval_required {
                                    "must approve"
                                } else {
                                    "is not required to approve"
                                },
                                revision.id
                            ),
                        });
                    // r[impl kiln.review.evidence.project_ci]
                    for evidence in &rule.required_evidence {
                        let scope = if let Some(required) = &facts.ci_required {
                            required
                                .iter()
                                .find(|required| required.project == evidence.project)
                                .map(|required| Some(required.scope_identity.as_deref()))
                        } else if evidence.project == change.project {
                            Some(None)
                        } else {
                            None
                        };
                        let observed = scope.and_then(|scope| latest_for(&evidence.project, scope));
                        let satisfied =
                            policy_valid && observed.is_some_and(CiFact::satisfies_required);
                        items.push(ChecklistItem {
                                key: alloc::format!(
                                    "evidence:{}:project_ci:{}",
                                    rule.id,
                                    evidence.project
                                ),
                                satisfied,
                                detail: alloc::format!(
                                    "ownership rule {} requires full clean CI for project {} at exact commit {} and its current scope identity",
                                    rule.id, evidence.project, ci_commit
                                ),
                            });
                    }
                    if let (Some(source), true) = (&rule.project, interface_changed(rule, files)) {
                        for requirement in interface_dependents(policy, facts, source) {
                            if !policy.require_ci {
                                let observed = latest_for(
                                    &requirement.project,
                                    Some(requirement.scope_identity.as_deref()),
                                );
                                items.push(ChecklistItem {
                                        key: alloc::format!(
                                            "interface_ci:{}:{}",
                                            rule.id,
                                            requirement.project
                                        ),
                                        satisfied: policy_valid
                                            && observed.is_some_and(CiFact::satisfies_required),
                                        detail: alloc::format!(
                                            "interface {} of rule {} requires full clean CI for affected project {} at exact commit {} and its current scope identity",
                                            rule.interface.join(", "),
                                            rule.id,
                                            requirement.project,
                                            ci_commit
                                        ),
                                    });
                            }
                            for dependent in policy.ownership.rules.iter().filter(|dependent| {
                                dependent.project.as_deref() == Some(requirement.project.as_str())
                                    && applicable(dependent, change)
                            }) {
                                let approved =
                                    change.votes.iter().filter(counts_for_approval).any(|vote| {
                                        vote.value == VoteValue::Approve
                                            && rule_owners(policy, dependent)
                                                .any(|owner| owner == &vote.actor)
                                    });
                                items.push(ChecklistItem {
                                        key: alloc::format!(
                                            "interface:{}:{}",
                                            rule.id,
                                            dependent.id
                                        ),
                                        satisfied: policy_valid && approved,
                                        detail: alloc::format!(
                                            "interface {} of rule {} requires one eligible non-author owner of dependent project {} rule {} to approve exact revision {}",
                                            rule.interface.join(", "),
                                            rule.id,
                                            requirement.project,
                                            dependent.id,
                                            revision.id
                                        ),
                                    });
                            }
                        }
                    }
                }
            }
        }
    }
    if policy.is_some_and(|policy| !policy.required_checks.is_empty()) {
        items.push(ChecklistItem {
            key: "checks".into(),
            satisfied: checks_ok,
            detail: typed_ci.map_or_else(
                || {
                    format!(
                        "required typed checks unmet: no selected CI run for review project {}",
                        change.project
                    )
                },
                |ci| {
                    format!(
                        "required typed checks {} on selected CI run {} for review project {}",
                        if checks_ok { "passed" } else { "unmet" },
                        ci.run_id,
                        change.project
                    )
                },
            ),
        });
    }
    Ok(Checklist {
        ready: items.iter().all(|item| item.satisfied),
        items,
        ci_run: latest.map(|ci| ci.run_id.clone()),
        advisory,
    })
}
