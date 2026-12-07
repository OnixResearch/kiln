//! Policy admission and ownership/change-class rule evaluation.
use super::*;

pub(super) fn rule_owners<'a>(
    policy: &'a Policy,
    rule: &'a OwnershipRule,
) -> impl Iterator<Item = &'a String> {
    rule.owners.iter().chain(
        rule.teams
            .iter()
            .flat_map(|team| policy.ownership.teams.get(team).into_iter().flatten()),
    )
}

/// Admit human policy once at shell configuration boundaries and again at authority.
/// r[impl kiln.review.parity.ownership]
pub fn validate_policy(policy: &Policy) -> ReviewResult<()> {
    let principal_valid =
        |principal: &String| !principal.trim().is_empty() && principal.trim() == principal;
    if policy.id.trim().is_empty()
        || policy.minimum_approvals == 0
        || policy.minimum_approvals as usize > policy.eligible_reviewers.len()
        || policy.submitters.is_empty()
        || !policy.eligible_reviewers.iter().all(principal_valid)
        || !policy.submitters.iter().all(principal_valid)
    {
        return fail(
            "invalid_policy",
            "policy needs attributable reviewers, submitters and achievable approvals",
        );
    }
    let mut required_checks = BTreeSet::new();
    if policy.required_checks.len() > 16
        || policy.required_checks.iter().any(|requirement| {
            !matches!(
                requirement.kind.as_str(),
                "test" | "property" | "differential" | "proof" | "build"
            ) || requirement.name.as_ref().is_some_and(|name| {
                name.trim().is_empty() || name.trim() != name || name.len() > 128
            }) || !required_checks.insert((requirement.kind.as_str(), requirement.name.as_deref()))
        })
    {
        return fail(
            "invalid_policy",
            "required typed checks need unique known kinds and bounded names",
        );
    }
    for (team, members) in &policy.ownership.teams {
        if !principal_valid(team)
            || members.is_empty()
            || !members
                .iter()
                .all(|member| policy.eligible_reviewers.contains(member))
        {
            return fail(
                "invalid_policy",
                "ownership teams must name nonempty eligible membership",
            );
        }
    }
    if policy.ownership.classes.len() > MAX_CHANGE_CLASSES {
        return fail(
            "invalid_policy",
            "ownership change classes exceed their named bound",
        );
    }
    let mut classes = BTreeSet::new();
    for class in &policy.ownership.classes {
        if !principal_valid(&class.id)
            || class.id == "logic"
            || !classes.insert(class.id.as_str())
            || class.paths.is_empty()
            || class.paths.len() > MAX_CHANGE_CLASS_PATTERNS
            || !class.paths.iter().all(|path| paths::valid_pattern(path))
        {
            return fail(
                "invalid_policy",
                "ownership change classes need unique non-logic identities and valid bounded paths",
            );
        }
    }
    if policy.ownership.dependents.len() > MAX_INTERFACE_DEPENDENTS
        || policy.ownership.dependents.iter().any(|(source, targets)| {
            !principal_valid(source)
                || source.len() > 128
                || targets.len() > MAX_INTERFACE_DEPENDENTS
                || targets.iter().any(|target| {
                    !principal_valid(target) || target.len() > 128 || target == source
                })
        })
    {
        return fail(
            "invalid_policy",
            "ownership dependents need bounded unique non-self project identities",
        );
    }
    let mut ids = BTreeSet::new();
    for rule in &policy.ownership.rules {
        if !principal_valid(&rule.id)
            || !ids.insert(&rule.id)
            || rule.paths.is_empty()
            || !rule.paths.iter().all(|path| paths::valid_pattern(path))
            || !rule
                .owners
                .iter()
                .all(|owner| policy.eligible_reviewers.contains(owner))
            || !rule
                .teams
                .iter()
                .all(|team| policy.ownership.teams.contains_key(team))
            || rule_owners(policy, rule).next().is_none()
            || rule.project.as_ref().is_some_and(|project| {
                project.trim().is_empty() || project.trim() != project || project.len() > 128
            })
            || rule.interface.len() > rule.paths.len()
            || !rule.interface.iter().all(|pattern| {
                paths::valid_pattern(pattern)
                    && (rule.paths.contains(pattern)
                        || (!pattern.contains(['*', '?'])
                            && rule
                                .paths
                                .iter()
                                .any(|allowed| paths::matches(allowed, pattern))))
            })
            || rule.interface.iter().collect::<BTreeSet<_>>().len() != rule.interface.len()
            || (!rule.interface.is_empty() && rule.project.is_none())
            || rule.target_refs.iter().any(|target| {
                !target.starts_with("refs/heads/")
                    || !paths::canonical(target)
                    || target.contains(['*', '?', '[', ']', ' ', '~', '^', ':'])
            })
        {
            return fail(
                "invalid_policy",
                "ownership rule needs unique identity, valid paths, known eligible owners and exact target refs",
            );
        }
    }
    for rule in &policy.ownership.rules {
        if rule.required_evidence.len() > MAX_OWNERSHIP_EVIDENCE {
            return fail(
                "invalid_policy",
                "ownership rule evidence exceeds its named bound",
            );
        }
        let mut projects = BTreeSet::new();
        for evidence in &rule.required_evidence {
            if evidence.project.trim().is_empty()
                || evidence.project.trim() != evidence.project
                || evidence.project.len() > 128
                || !projects.insert(evidence.project.as_str())
            {
                return fail(
                    "invalid_policy",
                    "ownership evidence needs a unique bounded project identity",
                );
            }
        }
        for (class, mode) in &rule.approval {
            if (class != "logic" && !classes.contains(class.as_str()))
                || (*mode == OwnershipApprovalMode::EvidenceOnly
                    && rule.required_evidence.is_empty())
            {
                return fail(
                    "invalid_policy",
                    "ownership approval must name a declared class and evidence-only needs evidence",
                );
            }
        }
    }
    optional_ci::validate(policy)?;
    Ok(())
}

pub(super) fn applicable(rule: &OwnershipRule, change: &Change) -> bool {
    rule.target_refs.is_empty() || rule.target_refs.contains(&change.target_ref)
}

pub(super) fn ownership_files<'a>(
    change: &Change,
    revision: &Revision,
    facts: &'a Facts,
) -> ReviewResult<&'a [ChangedFile]> {
    let Some(files) = facts
        .source
        .as_ref()
        .and_then(|source| source.changed_files.as_ref())
    else {
        return fail(
            "missing_changed_files",
            "ownership requires complete exact-source changed-file facts including rename paths",
        );
    };
    let paths: BTreeSet<_> = files.files.iter().map(|file| &file.path).collect();
    if !source_matches(change, revision, facts)
        || !files.complete
        || paths.len() != files.files.len()
        || paths != revision.files.iter().collect()
        || files.files.iter().any(|file| {
            !paths::canonical(&file.path)
                || file
                    .old_path
                    .as_ref()
                    .is_some_and(|path| !paths::canonical(path))
        })
    {
        return fail(
            "invalid_changed_files",
            "ownership changed-file facts must be complete and match the exact revision paths",
        );
    }
    Ok(&files.files)
}

/// The first ownership rule, in policy order, that applies to `path` on `target_ref`.
#[must_use]
pub fn owning_rule<'a>(
    ownership: &'a OwnershipPolicy,
    target_ref: &str,
    path: &str,
) -> Option<&'a str> {
    ownership
        .rules
        .iter()
        .find(|rule| {
            (rule.target_refs.is_empty() || rule.target_refs.contains(target_ref))
                && rule
                    .paths
                    .iter()
                    .any(|pattern| paths::matches(pattern, path))
        })
        .map(|rule| rule.id.as_str())
}
/// The first policy class whose patterns match every current and old changed
/// path. Empty or incomplete facts fall back to the reserved `logic` class.
pub(super) fn change_class<'a>(ownership: &'a OwnershipPolicy, files: &[ChangedFile]) -> &'a str {
    if files.is_empty() {
        return "logic";
    }
    ownership
        .classes
        .iter()
        .find(|class| {
            files.iter().all(|file| {
                class
                    .paths
                    .iter()
                    .any(|pattern| paths::matches(pattern, &file.path))
                    && file.old_path.as_ref().is_none_or(|old| {
                        class
                            .paths
                            .iter()
                            .any(|pattern| paths::matches(pattern, old))
                    })
            })
        })
        .map_or("logic", |class| class.id.as_str())
}

pub(super) fn rule_matches(rule: &OwnershipRule, files: &[ChangedFile]) -> bool {
    files.iter().any(|file| {
        rule.paths.iter().any(|pattern| {
            paths::matches(pattern, &file.path)
                || file
                    .old_path
                    .as_ref()
                    .is_some_and(|path| paths::matches(pattern, path))
        })
    })
}

pub(super) fn interface_dependents<'a>(
    policy: &'a Policy,
    facts: &'a Facts,
    source: &'a str,
) -> impl Iterator<Item = &'a CiRequirement> + 'a {
    let explicit = policy.ownership.dependents.get(source);
    facts
        .ci_required
        .iter()
        .flatten()
        .filter(move |requirement| {
            requirement.project != source
                && explicit.is_none_or(|targets| targets.contains(&requirement.project))
        })
}

pub(super) fn interface_changed(rule: &OwnershipRule, files: &[ChangedFile]) -> bool {
    rule.interface.iter().any(|pattern| {
        files.iter().any(|file| {
            paths::matches(pattern, &file.path)
                || file
                    .old_path
                    .as_ref()
                    .is_some_and(|path| paths::matches(pattern, path))
        })
    })
}

pub(super) fn automatic_reviewers(
    change: &Change,
    revision: &Revision,
    facts: &Facts,
) -> ReviewResult<BTreeSet<String>> {
    let mut reviewers = BTreeSet::new();
    let Some(policy) = &facts.policy else {
        return Ok(reviewers);
    };
    validate_policy(policy)?;
    if !policy
        .ownership
        .rules
        .iter()
        .any(|rule| applicable(rule, change))
    {
        return Ok(reviewers);
    }
    let files = ownership_files(change, revision, facts)?;
    for rule in &policy.ownership.rules {
        if applicable(rule, change) && rule_matches(rule, files) {
            reviewers.extend(
                rule_owners(policy, rule)
                    .filter(|principal| {
                        **principal != change.owner && **principal != revision.author
                    })
                    .cloned(),
            );
        }
    }
    for rule in &policy.ownership.rules {
        let Some(source) = &rule.project else {
            continue;
        };
        if !applicable(rule, change) || !interface_changed(rule, files) {
            continue;
        }
        for requirement in interface_dependents(policy, facts, source) {
            for dependent in policy.ownership.rules.iter().filter(|dependent| {
                dependent.project.as_deref() == Some(requirement.project.as_str())
                    && applicable(dependent, change)
            }) {
                reviewers.extend(
                    rule_owners(policy, dependent)
                        .filter(|principal| {
                            **principal != change.owner && **principal != revision.author
                        })
                        .cloned(),
                );
            }
        }
    }
    Ok(reviewers)
}
