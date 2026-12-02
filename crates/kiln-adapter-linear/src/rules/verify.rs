//! Policy validation and offline preflight checks.

/// Validate a [`super::LinearIntakePolicy`] without touching any filesystem or network resource.
pub fn validate_linear_policy(
    policy: &super::LinearIntakePolicy,
) -> kiln_provider_api::PortResult<()> {
    validate_team_and_base(policy)?;
    validate_core_bounds(policy)?;
    validate_filters(policy)?;
    validate_obligations_and_scopes(policy)
}

fn validate_team_and_base(policy: &super::LinearIntakePolicy) -> kiln_provider_api::PortResult<()> {
    if policy.team_key.is_none() && policy.team_id.is_none() {
        return Err(crate::domain(
            "linear_policy_team",
            "policy.team",
            "Linear intake policy must specify team_key or team_id",
        ));
    }
    if let Some(team_key) = &policy.team_key
        && !crate::valid_team_key(team_key)
    {
        return Err(crate::domain(
            "linear_policy_team_key",
            "policy.team_key",
            "Linear team_key must be uppercase ASCII [A-Z][A-Z0-9]{0,15}",
        ));
    }
    if let Some(team_id) = &policy.team_id
        && !bounded_id(team_id, super::MAX_TEAM_ID_BYTES)
    {
        return Err(crate::domain(
            "linear_policy_team_id",
            "policy.team_id",
            "Linear team_id is empty, oversized, or contains control/whitespace characters",
        ));
    }
    if let Some(base) = &policy.base {
        base.validate()?;
    }
    if let Some(branch) = &policy.base_branch
        && !kiln_forge_shell::webhook::valid_branch_reference(branch)
    {
        return Err(crate::domain(
            "linear_policy_base_branch",
            "policy.base_branch",
            "Linear base_branch is not a valid Git branch reference",
        ));
    }
    Ok(())
}

fn validate_core_bounds(policy: &super::LinearIntakePolicy) -> kiln_provider_api::PortResult<()> {
    if !bounded_identifier(
        &policy.repository,
        kiln_core::implementation::MAX_REPOSITORY_BYTES,
    ) || !bounded_identifier(&policy.project, 100)
        || !bounded_identifier(&policy.actor, kiln_core::implementation::MAX_ACTOR_BYTES)
        || policy.requested_outcome.trim().is_empty()
        || policy.requested_outcome.len() > kiln_core::implementation::MAX_OUTCOME_BYTES
        || policy.requested_outcome.contains('\0')
        || policy.acceptance.is_empty()
        || policy.acceptance.len() > kiln_core::implementation::MAX_ACCEPTANCE
        || policy.dependencies.len() > kiln_core::implementation::MAX_DEPENDENCIES
        || policy.permitted_paths.len() > kiln_core::implementation::MAX_PATHS
        || policy.permitted_effects.len() > kiln_core::implementation::MAX_EFFECTS
        || policy.budget.attempts == 0
        || policy.budget.attempts > kiln_core::implementation::MAX_ATTEMPTS_BOUND
        || policy.budget.minutes_per_attempt == 0
        || policy.budget.minutes_per_attempt > kiln_core::implementation::MAX_MINUTES_PER_ATTEMPT
    {
        return Err(crate::domain(
            "linear_policy_bounds",
            "policy",
            "Linear intake policy is incomplete or exceeds a reviewed bound",
        ));
    }
    Ok(())
}

fn validate_filters(policy: &super::LinearIntakePolicy) -> kiln_provider_api::PortResult<()> {
    for state_type in &policy.state_types {
        if !super::ADMISSIBLE_STATE_TYPES.contains(&state_type.as_str()) {
            return Err(crate::domain(
                "linear_policy_state_type",
                "policy.state_types",
                "Linear state_types may only contain open workflow state types (triage, backlog, unstarted, started)",
            ));
        }
    }
    validate_filter_set(
        &policy.state_names,
        "linear_policy_state_names",
        "policy.state_names",
        "Linear state_names filter is malformed or exceeds its bound",
    )?;
    validate_filter_set(
        &policy.labels,
        "linear_policy_labels",
        "policy.labels",
        "Linear labels filter is malformed or exceeds its bound",
    )?;
    validate_filter_set(
        &policy.exclude_labels,
        "linear_policy_exclude_labels",
        "policy.exclude_labels",
        "Linear exclude_labels filter is malformed or exceeds its bound",
    )
}

fn validate_filter_set(
    values: &std::collections::BTreeSet<String>,
    code: &str,
    field: &str,
    message: &str,
) -> kiln_provider_api::PortResult<()> {
    if values.len() > super::MAX_FILTER_ENTRIES
        || values.iter().any(|value| !valid_filter_value(value))
    {
        return Err(crate::domain(code, field, message));
    }
    Ok(())
}

fn validate_obligations_and_scopes(
    policy: &super::LinearIntakePolicy,
) -> kiln_provider_api::PortResult<()> {
    let mut obligation_ids = std::collections::BTreeSet::new();
    for obligation in &policy.acceptance {
        if !bounded_identifier(&obligation.id, 128)
            || obligation.statement.trim().is_empty()
            || obligation.statement.len() > kiln_core::implementation::MAX_OBLIGATION_BYTES
            || obligation.statement.contains('\0')
            || !obligation_ids.insert(obligation.id.as_str())
        {
            return Err(crate::domain(
                "linear_policy_acceptance",
                "policy.acceptance",
                "Linear acceptance obligations are empty, oversized, or duplicated",
            ));
        }
    }
    for path in &policy.permitted_paths {
        if !valid_relative_path(path) {
            return Err(crate::domain(
                "linear_policy_path",
                "policy.permitted_paths",
                "Linear permitted path must be repository-relative without traversal",
            ));
        }
    }
    for effect in &policy.permitted_effects {
        if !bounded_identifier(effect, 64) {
            return Err(crate::domain(
                "linear_policy_effect",
                "policy.permitted_effects",
                "Linear permitted effect is empty or malformed",
            ));
        }
    }
    Ok(())
}

/// Preflight a Linear intake policy and enrollment using one synthetic probe issue
/// against an empty in-memory [`kiln_core::implementation::WorkLedger`], without network or SQLite access.
pub fn check_linear_policy(
    policy: &super::LinearIntakePolicy,
    enrollment: &kiln_core::implementation::Enrollment,
) -> kiln_provider_api::PortResult<super::LinearPolicyCheck> {
    policy.validate()?;
    let probe_team_key = policy.team_key.as_deref().unwrap_or("ENG").to_owned();
    let probe_team_id = policy
        .team_id
        .as_deref()
        .unwrap_or("team-preflight")
        .to_owned();
    let probe_issue = crate::intake::LinearIssue {
        id: "issue-preflight-1".to_owned(),
        identifier: format!("{probe_team_key}-1"),
        title: "Linear policy preflight probe".to_owned(),
        description: None,
        priority: 3,
        state: crate::intake::LinearState {
            name: policy
                .state_names
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| "Todo".to_owned()),
            state_type: policy
                .state_types
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| "unstarted".to_owned()),
        },
        team: Some(crate::intake::LinearTeam {
            id: probe_team_id,
            key: probe_team_key,
        }),
        labels: policy.labels.iter().cloned().collect(),
        blocked_by: Vec::new(),
        updated_at: "2026-12-02T00:00:00.000Z".to_owned(),
        url: Some("https://linear.app/preflight/issue/ENG-1".to_owned()),
        branch_name: None,
    };
    let work = crate::intake::project_linear_issue_to_work(policy, &probe_issue, 1)?;
    let mut ledger = crate::defaults::empty_work_ledger()?;
    ledger.admit(&work, None, enrollment)?;
    Ok(super::LinearPolicyCheck {
        policy: "admitted",
        repository: policy.repository.clone(),
        team_key: policy.team_key.clone(),
        team_id: policy.team_id.clone(),
    })
}

pub(crate) fn bounded_identifier(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

pub(crate) fn bounded_id(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && !value
            .chars()
            .any(|ch| ch.is_control() || ch.is_ascii_whitespace())
}

pub(crate) fn valid_filter_value(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= super::MAX_FILTER_VALUE_BYTES
        && !value.chars().any(char::is_control)
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= kiln_core::implementation::MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains("**"))
}
