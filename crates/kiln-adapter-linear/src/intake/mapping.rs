//! Projection of validated Linear and provider-neutral tracked issues to `ImplementationWork`.

/// Convert one validated [`super::LinearIssue`] into a provider-neutral [`kiln_provider_api::issue_tracker::TrackedIssue`].
pub fn linear_issue_to_tracked(
    issue: &super::LinearIssue,
) -> kiln_provider_api::PortResult<kiln_provider_api::issue_tracker::TrackedIssue> {
    let updated_at_ms = super::verify::validate_issue(issue)?;
    let version = super::canonical_issue_version(issue, updated_at_ms)?;
    let issue_ref = encode_linear_external_ref(&issue.identifier)?;
    let state_category =
        if crate::policy::CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str()) {
            kiln_provider_api::issue_tracker::IssueStateCategory::Closed
        } else {
            kiln_provider_api::issue_tracker::IssueStateCategory::Open
        };
    let mut blocked_by = Vec::with_capacity(issue.blocked_by.len());
    for blocker in &issue.blocked_by {
        let blocker_ref =
            kiln_core::types::ExternalRef::new("linear", "issue", &blocker.identifier).map_err(
                |_| {
                    crate::domain(
                        "linear_issue_relations",
                        "issue.blockedBy",
                        "Linear blocker identifier could not be encoded as ExternalRef",
                    )
                },
            )?;
        blocked_by.push(kiln_provider_api::issue_tracker::IssueDependency {
            issue_ref: blocker_ref,
            native_id: blocker.identifier.clone(),
            state_category: if blocker.is_active() {
                kiln_provider_api::issue_tracker::IssueStateCategory::Open
            } else {
                kiln_provider_api::issue_tracker::IssueStateCategory::Closed
            },
        });
    }
    Ok(kiln_provider_api::issue_tracker::TrackedIssue {
        issue_ref,
        native_id: issue.identifier.clone(),
        provider_internal_id: Some(issue.id.clone()),
        scope_key: issue.team.as_ref().map(|t| t.key.clone()),
        scope_id: issue.team.as_ref().map(|t| t.id.clone()),
        title: issue.title.clone(),
        description: issue.description.clone(),
        state_name: issue.state.name.clone(),
        state_kind: issue.state.state_type.clone(),
        state_category,
        priority: issue.priority,
        labels: issue.labels.clone(),
        blocked_by,
        updated_at_ms,
        url: issue.url.clone(),
        branch_hint: issue.branch_name.clone(),
        version,
    })
}

/// Classify and project one provider-neutral [`kiln_provider_api::issue_tracker::TrackedIssue`] against `policy`.
pub fn classify_and_project_tracked(
    policy: &crate::policy::LinearIntakePolicy,
    issue: &kiln_provider_api::issue_tracker::TrackedIssue,
    sequence_override: Option<u64>,
) -> kiln_provider_api::PortResult<super::LinearIssueAdmission> {
    super::verify::validate_tracked_issue(issue)?;
    let sequence = sequence_override.unwrap_or(issue.updated_at_ms);
    if issue.state_category == kiln_provider_api::issue_tracker::IssueStateCategory::Closed {
        return Ok(super::LinearIssueAdmission::Closed {
            identifier: issue.native_id.clone(),
            sequence,
            source_version: issue.version.clone(),
        });
    }
    if !tracked_matches_policy(policy, issue) {
        return Ok(super::LinearIssueAdmission::Unselected {
            identifier: issue.native_id.clone(),
            sequence,
            source_version: issue.version.clone(),
        });
    }
    let active_blockers: Vec<&str> = issue
        .blocked_by
        .iter()
        .filter(|dep| {
            dep.state_category == kiln_provider_api::issue_tracker::IssueStateCategory::Open
        })
        .map(|dep| dep.native_id.as_str())
        .collect();
    let alias = kiln_core::implementation::SourceRef {
        kind: kiln_core::implementation::WorkSourceKind::LinearIssue,
        source: issue.issue_ref.clone(),
        native_id: issue.native_id.clone(),
        version: issue.version.clone(),
    };
    let work = build_work_item(
        policy,
        WorkInputs {
            identifier: &issue.native_id,
            raw_title: &issue.title,
            priority: issue.priority,
            sequence,
            active_blockers,
            alias,
        },
    )?;
    Ok(super::LinearIssueAdmission::Work(Box::new(work)))
}

/// Classify one validated [`super::LinearIssue`] against `policy` and project admitted issues
/// to [`kiln_core::implementation::ImplementationWork`].
pub fn classify_and_project(
    policy: &crate::policy::LinearIntakePolicy,
    issue: &super::LinearIssue,
    sequence_override: Option<u64>,
) -> kiln_provider_api::PortResult<super::LinearIssueAdmission> {
    let updated_ms = super::verify::validate_issue(issue)?;
    let sequence = sequence_override.unwrap_or(updated_ms);
    let source_version = super::canonical_issue_version(issue, updated_ms)?;

    if crate::policy::CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str()) {
        return Ok(super::LinearIssueAdmission::Closed {
            identifier: issue.identifier.clone(),
            sequence,
            source_version,
        });
    }
    if !super::verify::matches_policy_filters(policy, issue) {
        return Ok(super::LinearIssueAdmission::Unselected {
            identifier: issue.identifier.clone(),
            sequence,
            source_version,
        });
    }
    let work = project_linear_issue_to_work(policy, issue, sequence)?;
    Ok(super::LinearIssueAdmission::Work(Box::new(work)))
}

/// Project one validated open [`super::LinearIssue`] into a canonical [`kiln_core::implementation::ImplementationWork`].
pub fn project_linear_issue_to_work(
    policy: &crate::policy::LinearIntakePolicy,
    issue: &super::LinearIssue,
    sequence: u64,
) -> kiln_provider_api::PortResult<kiln_core::implementation::ImplementationWork> {
    let updated_ms = super::verify::validate_issue(issue)?;
    let source_version = super::canonical_issue_version(issue, updated_ms)?;
    let active_blockers: Vec<&str> = issue
        .blocked_by
        .iter()
        .filter(|blocker| blocker.is_active())
        .map(|blocker| blocker.identifier.as_str())
        .collect();
    let alias = kiln_core::implementation::SourceRef {
        kind: kiln_core::implementation::WorkSourceKind::LinearIssue,
        source: encode_linear_external_ref(&issue.identifier)?,
        native_id: issue.identifier.clone(),
        version: source_version,
    };
    build_work_item(
        policy,
        WorkInputs {
            identifier: &issue.identifier,
            raw_title: &issue.title,
            priority: issue.priority,
            sequence,
            active_blockers,
            alias,
        },
    )
}

struct WorkInputs<'a> {
    identifier: &'a str,
    raw_title: &'a str,
    priority: u8,
    sequence: u64,
    active_blockers: Vec<&'a str>,
    alias: kiln_core::implementation::SourceRef,
}

fn build_work_item(
    policy: &crate::policy::LinearIntakePolicy,
    mut inputs: WorkInputs<'_>,
) -> kiln_provider_api::PortResult<kiln_core::implementation::ImplementationWork> {
    let priority = policy.priority_map.map(inputs.priority)?;
    let title = format!("{}: {}", inputs.identifier, inputs.raw_title.trim());
    if title.len() > kiln_core::implementation::MAX_TITLE_BYTES {
        return Err(crate::domain(
            "linear_issue_title_bound",
            "issue.title",
            "projected Linear work title exceeds Kiln MAX_TITLE_BYTES",
        ));
    }
    let mut dependencies = policy.dependencies.clone();
    let mut seen_deps: std::collections::BTreeSet<String> = dependencies
        .iter()
        .map(|id| id.as_str().to_owned())
        .collect();
    inputs.active_blockers.sort_unstable();
    inputs.active_blockers.dedup();
    for blocker_id in inputs.active_blockers {
        let dep_id = super::linear_blocker_dependency_id(&policy.repository, blocker_id)?;
        if seen_deps.insert(dep_id.as_str().to_owned()) {
            if dependencies.len() >= kiln_core::implementation::MAX_DEPENDENCIES {
                return Err(crate::domain(
                    "linear_issue_dependencies_bound",
                    "issue.blockedBy",
                    "projected Linear dependencies exceed Kiln MAX_DEPENDENCIES",
                ));
            }
            dependencies.push(dep_id);
        }
    }
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: inputs.sequence,
        actor: policy.actor.clone(),
        repository: policy.repository.clone(),
        project: policy.project.clone(),
        base: policy.base.clone(),
        title,
        requested_outcome: policy.requested_outcome.clone(),
        acceptance: policy.acceptance.clone(),
        dependencies,
        permitted_paths: policy.permitted_paths.clone(),
        permitted_effects: policy.permitted_effects.clone(),
        verification_profile: policy.verification_profile.clone(),
        budget: policy.budget,
        terminal_policy: policy.terminal_policy,
        priority,
        aliases: vec![inputs.alias],
    })
}

fn encode_linear_external_ref(
    identifier: &str,
) -> kiln_provider_api::PortResult<kiln_core::types::ExternalRef> {
    kiln_core::types::ExternalRef::new("linear", "issue", identifier).map_err(|_| {
        crate::domain(
            "linear_issue_identifier",
            "issue.identifier",
            "Linear issue identifier could not be encoded as ExternalRef",
        )
    })
}

fn tracked_matches_policy(
    policy: &crate::policy::LinearIntakePolicy,
    issue: &kiln_provider_api::issue_tracker::TrackedIssue,
) -> bool {
    if let Some(expected_key) = &policy.team_key {
        let is_id_team_match = crate::identifier_team_key(&issue.native_id)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected_key));
        let is_payload_team_match = issue
            .scope_key
            .as_deref()
            .is_none_or(|key| key.eq_ignore_ascii_case(expected_key));
        if !is_id_team_match || !is_payload_team_match {
            return false;
        }
    }
    if let Some(expected_id) = &policy.team_id
        && issue.scope_id.as_deref() != Some(expected_id.as_str())
    {
        return false;
    }
    super::verify::matches_state_and_labels(
        policy,
        &issue.state_kind,
        &issue.state_name,
        &issue.labels,
    )
}
