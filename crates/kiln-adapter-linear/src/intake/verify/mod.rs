//! Pure Linear issue validation and policy filter matching.

mod digest;

pub use digest::{canonical_issue_version, linear_blocker_dependency_id};

pub(super) fn matches_policy_filters(
    policy: &crate::policy::LinearIntakePolicy,
    issue: &super::LinearIssue,
) -> bool {
    if let Some(expected_key) = &policy.team_key {
        let is_id_team_match = crate::identifier_team_key(&issue.identifier)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected_key));
        let is_payload_team_match = issue
            .team
            .as_ref()
            .is_none_or(|team| team.key.eq_ignore_ascii_case(expected_key));
        if !is_id_team_match || !is_payload_team_match {
            return false;
        }
    }
    if let Some(expected_id) = &policy.team_id {
        let Some(team) = &issue.team else {
            return false;
        };
        if team.id != *expected_id {
            return false;
        }
    }
    matches_state_and_labels(
        policy,
        &issue.state.state_type,
        &issue.state.name,
        &issue.labels,
    )
}

pub(super) fn matches_state_and_labels(
    policy: &crate::policy::LinearIntakePolicy,
    state_type: &str,
    state_name: &str,
    labels: &[String],
) -> bool {
    if !policy.state_types.is_empty() && !policy.state_types.contains(state_type) {
        return false;
    }
    if !policy.state_names.is_empty() && !policy.state_names.contains(state_name) {
        return false;
    }
    if !policy.labels.is_empty() && !labels.iter().any(|label| policy.labels.contains(label)) {
        return false;
    }
    if !policy.exclude_labels.is_empty()
        && labels
            .iter()
            .any(|label| policy.exclude_labels.contains(label))
    {
        return false;
    }
    true
}

pub(super) fn validate_issue(issue: &super::LinearIssue) -> kiln_provider_api::PortResult<u64> {
    validate_issue_identity_and_text(issue)?;
    validate_issue_state_and_metadata(issue)?;
    validate_issue_blockers_and_links(issue)?;
    let updated_ms = crate::parse_iso8601_millis(&issue.updated_at).ok_or_else(|| {
        crate::domain(
            "linear_issue_updated_at",
            "issue.updatedAt",
            "Linear issue updatedAt must be a valid RFC 3339 UTC timestamp",
        )
    })?;
    if updated_ms == 0 {
        return Err(crate::domain(
            "linear_issue_updated_at",
            "issue.updatedAt",
            "Linear issue updatedAt must be positive",
        ));
    }
    Ok(updated_ms)
}

fn validate_issue_identity_and_text(
    issue: &super::LinearIssue,
) -> kiln_provider_api::PortResult<()> {
    if !crate::rules::verify::bounded_id(&issue.id, super::MAX_ISSUE_ID_BYTES) {
        return Err(crate::domain(
            "linear_issue_id",
            "issue.id",
            "Linear issue id is empty, oversized, or malformed",
        ));
    }
    if !crate::valid_linear_identifier(&issue.identifier) {
        return Err(crate::domain(
            "linear_issue_identifier",
            "issue.identifier",
            "Linear issue identifier must match <TEAM>-<N> (e.g. ENG-123)",
        ));
    }
    if issue.title.trim().is_empty()
        || issue.title.len() > super::MAX_ISSUE_TITLE_BYTES
        || issue.title.contains('\0')
        || issue.title.chars().any(|ch| ch.is_control() && ch != '\t')
    {
        return Err(crate::domain(
            "linear_issue_title",
            "issue.title",
            "Linear issue title is empty, oversized, or contains control characters",
        ));
    }
    if let Some(desc) = &issue.description
        && (desc.len() > super::MAX_ISSUE_DESCRIPTION_BYTES || desc.contains('\0'))
    {
        return Err(crate::domain(
            "linear_issue_description",
            "issue.description",
            "Linear issue description exceeds its byte bound or contains NUL",
        ));
    }
    if issue.priority > 4 {
        return Err(crate::domain(
            "linear_issue_priority",
            "issue.priority",
            "Linear issue priority must be in 0..=4",
        ));
    }
    Ok(())
}

fn validate_issue_state_and_metadata(
    issue: &super::LinearIssue,
) -> kiln_provider_api::PortResult<()> {
    if !crate::policy::ADMISSIBLE_STATE_TYPES.contains(&issue.state.state_type.as_str())
        && !crate::policy::CLOSED_STATE_TYPES.contains(&issue.state.state_type.as_str())
    {
        return Err(crate::domain(
            "linear_issue_state",
            "issue.state.type",
            "Linear issue state type is unsupported",
        ));
    }
    if !crate::rules::verify::valid_filter_value(&issue.state.name) {
        return Err(crate::domain(
            "linear_issue_state",
            "issue.state.name",
            "Linear issue state name is empty, oversized, or malformed",
        ));
    }
    if let Some(team) = &issue.team
        && (!crate::rules::verify::bounded_id(&team.id, crate::policy::MAX_TEAM_ID_BYTES)
            || !crate::valid_team_key(&team.key))
    {
        return Err(crate::domain(
            "linear_issue_team",
            "issue.team",
            "Linear issue team metadata is malformed",
        ));
    }
    if issue.labels.len() > super::MAX_ISSUE_LABELS
        || issue
            .labels
            .iter()
            .any(|label| !crate::rules::verify::valid_filter_value(label))
    {
        return Err(crate::domain(
            "linear_issue_labels",
            "issue.labels",
            "Linear issue labels exceed bound or contain malformed names",
        ));
    }
    Ok(())
}

fn validate_issue_blockers_and_links(
    issue: &super::LinearIssue,
) -> kiln_provider_api::PortResult<()> {
    if issue.blocked_by.len() > super::MAX_ISSUE_RELATIONS {
        return Err(crate::domain(
            "linear_issue_relations",
            "issue.relations",
            "Linear issue relations exceed bound",
        ));
    }
    for blocker in &issue.blocked_by {
        if !crate::valid_linear_identifier(&blocker.identifier) {
            return Err(crate::domain(
                "linear_issue_relations",
                "issue.blockedBy",
                "Linear blocker identifier is malformed",
            ));
        }
        if let Some(state_type) = &blocker.state_type
            && !crate::policy::ADMISSIBLE_STATE_TYPES.contains(&state_type.as_str())
            && !crate::policy::CLOSED_STATE_TYPES.contains(&state_type.as_str())
        {
            return Err(crate::domain(
                "linear_issue_relations",
                "issue.blockedBy.state",
                "Linear blocker state type is unsupported",
            ));
        }
    }
    if let Some(url) = &issue.url
        && (url.is_empty()
            || url.len() > super::MAX_URL_BYTES
            || !(url.starts_with("https://") || url.starts_with("http://"))
            || !url.bytes().all(|byte| (0x21..=0x7e).contains(&byte)))
    {
        return Err(crate::domain(
            "linear_issue_url",
            "issue.url",
            "Linear issue URL is malformed or oversized",
        ));
    }
    if let Some(branch) = &issue.branch_name
        && (branch.is_empty()
            || branch.len() > super::MAX_BRANCH_NAME_BYTES
            || branch
                .chars()
                .any(|ch| ch.is_control() || ch.is_ascii_whitespace()))
    {
        return Err(crate::domain(
            "linear_issue_branch",
            "issue.branchName",
            "Linear issue branchName is malformed or oversized",
        ));
    }
    Ok(())
}

pub(crate) fn validate_tracked_issue(
    issue: &kiln_provider_api::issue_tracker::TrackedIssue,
) -> kiln_provider_api::PortResult<()> {
    issue.issue_ref.validate()?;
    if !crate::valid_linear_identifier(&issue.native_id) {
        return Err(crate::domain(
            "linear_issue_identifier",
            "issue.native_id",
            "tracked Linear issue identifier is malformed",
        ));
    }
    if issue.title.trim().is_empty()
        || issue.title.len() > super::MAX_ISSUE_TITLE_BYTES
        || issue.title.contains('\0')
    {
        return Err(crate::domain(
            "linear_issue_title",
            "issue.title",
            "tracked issue title is empty, oversized, or contains NUL",
        ));
    }
    if issue.priority > 4 {
        return Err(crate::domain(
            "linear_issue_priority",
            "issue.priority",
            "tracked issue priority must be in 0..=4",
        ));
    }
    if issue.updated_at_ms == 0 {
        return Err(crate::domain(
            "linear_issue_updated_at",
            "issue.updated_at_ms",
            "tracked issue updated_at_ms must be positive",
        ));
    }
    Ok(())
}
