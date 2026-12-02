//! Pure typed Linear intake policy, priority mapping, and offline preflight validation.

use std::collections::BTreeSet;

use kiln_core::implementation::{
    AcceptanceObligation, Enrollment, MAX_ACCEPTANCE, MAX_ACTOR_BYTES, MAX_ATTEMPTS_BOUND,
    MAX_DEPENDENCIES, MAX_EFFECTS, MAX_MINUTES_PER_ATTEMPT, MAX_OBLIGATION_BYTES,
    MAX_OUTCOME_BYTES, MAX_PATH_BYTES, MAX_PATHS, MAX_REPOSITORY_BYTES, TerminalPolicy, WorkBudget,
    WorkLedger,
};
use kiln_core::types::{ContentId, ExternalRef};
use kiln_provider_api::PortResult;
use serde::{Deserialize, Serialize};

use crate::{domain, valid_team_key};

/// Maximum filter entries for labels or state names in one policy.
pub const MAX_FILTER_ENTRIES: usize = 64;
/// Maximum byte length for one Linear label or workflow state name.
pub const MAX_FILTER_VALUE_BYTES: usize = 128;
/// Maximum byte length for one Linear team ID / UUID.
pub const MAX_TEAM_ID_BYTES: usize = 128;

/// Admissible open Linear workflow state types (`completed` and `canceled` are terminal/closed).
pub const ADMISSIBLE_STATE_TYPES: [&str; 4] = ["triage", "backlog", "unstarted", "started"];
/// Closed/terminal Linear workflow state types.
pub const CLOSED_STATE_TYPES: [&str; 2] = ["completed", "canceled"];

/// Explicit mapping from Linear's `0..=4` issue priority scale to Kiln's `u8` priority
/// (where higher Kiln priority ranks earlier in `WorkLedger::ranked()`).
///
/// Linear priority scale:
/// - `0`: No priority
/// - `1`: Urgent
/// - `2`: High
/// - `3`: Medium
/// - `4`: Low
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearPriorityMap {
    pub none: u8,
    pub urgent: u8,
    pub high: u8,
    pub medium: u8,
    pub low: u8,
}

impl Default for LinearPriorityMap {
    fn default() -> Self {
        Self {
            urgent: 100,
            high: 75,
            medium: 50,
            low: 25,
            none: 10,
        }
    }
}

impl LinearPriorityMap {
    /// Translate one Linear priority integer (`0..=4`) into a Kiln `u8` priority.
    pub fn map(&self, linear_priority: u8) -> PortResult<u8> {
        match linear_priority {
            0 => Ok(self.none),
            1 => Ok(self.urgent),
            2 => Ok(self.high),
            3 => Ok(self.medium),
            4 => Ok(self.low),
            _ => Err(domain(
                "linear_issue_priority",
                "issue.priority",
                "Linear issue priority must be in 0..=4",
            )),
        }
    }
}

/// Operator-authored policy governing Linear issue intake for one enrolled repository.
///
/// Free-form Linear issue prose never grants execution permission, paths, or effects;
/// all execution boundaries come from this policy and Kiln's enrollment.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinearIntakePolicy {
    pub repository: String,
    pub project: String,
    /// Enrolled Kiln actor recorded on admitted work items.
    pub actor: String,
    /// Linear team key (e.g., `"ENG"`). At least one of `team_key` or `team_id` must be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_key: Option<String>,
    /// Linear team UUID/ID. At least one of `team_key` or `team_id` must be set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Optional Linear workflow state types to admit (subset of `triage`, `backlog`, `unstarted`, `started`).
    /// Empty admits all non-terminal open states.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub state_types: BTreeSet<String>,
    /// Optional exact workflow state names to admit (e.g., `"Todo"`, `"In Progress"`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub state_names: BTreeSet<String>,
    /// Optional exact label names: when non-empty, an issue must carry at least one listed label.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub labels: BTreeSet<String>,
    /// Optional exact label names that exclude an issue from admission.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub exclude_labels: BTreeSet<String>,
    /// Exact resolved base git commit / ref frozen into admitted work, when supplied by operator policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ExternalRef>,
    /// Optional target branch metadata hint (validated as a Git branch reference).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// Operator-supplied requested outcome.
    pub requested_outcome: String,
    pub acceptance: Vec<AcceptanceObligation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<ContentId>,
    pub permitted_paths: Vec<String>,
    pub permitted_effects: BTreeSet<String>,
    pub verification_profile: ContentId,
    pub budget: WorkBudget,
    pub terminal_policy: TerminalPolicy,
    #[serde(default)]
    pub priority_map: LinearPriorityMap,
}

impl LinearIntakePolicy {
    /// Validate policy bounds, team selectors, filters, paths, effects, and budget.
    pub fn validate(&self) -> PortResult<()> {
        validate_linear_policy(self)
    }
}

/// Result of offline intake preflight (`kiln-linear-intake policy-check`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LinearPolicyCheck {
    pub policy: &'static str,
    pub repository: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
}

/// Validate a [`LinearIntakePolicy`] without touching any filesystem or network resource.
pub fn validate_linear_policy(policy: &LinearIntakePolicy) -> PortResult<()> {
    if policy.team_key.is_none() && policy.team_id.is_none() {
        return Err(domain(
            "linear_policy_team",
            "policy.team",
            "Linear intake policy must specify team_key or team_id",
        ));
    }
    if let Some(team_key) = &policy.team_key
        && !valid_team_key(team_key)
    {
        return Err(domain(
            "linear_policy_team_key",
            "policy.team_key",
            "Linear team_key must be uppercase ASCII [A-Z][A-Z0-9]{0,15}",
        ));
    }
    if let Some(team_id) = &policy.team_id
        && !bounded_id(team_id, MAX_TEAM_ID_BYTES)
    {
        return Err(domain(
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
        return Err(domain(
            "linear_policy_base_branch",
            "policy.base_branch",
            "Linear base_branch is not a valid Git branch reference",
        ));
    }
    if !bounded_identifier(&policy.repository, MAX_REPOSITORY_BYTES)
        || !bounded_identifier(&policy.project, 100)
        || !bounded_identifier(&policy.actor, MAX_ACTOR_BYTES)
        || policy.requested_outcome.trim().is_empty()
        || policy.requested_outcome.len() > MAX_OUTCOME_BYTES
        || policy.requested_outcome.contains('\0')
        || policy.acceptance.is_empty()
        || policy.acceptance.len() > MAX_ACCEPTANCE
        || policy.dependencies.len() > MAX_DEPENDENCIES
        || policy.permitted_paths.len() > MAX_PATHS
        || policy.permitted_effects.len() > MAX_EFFECTS
        || policy.budget.attempts == 0
        || policy.budget.attempts > MAX_ATTEMPTS_BOUND
        || policy.budget.minutes_per_attempt == 0
        || policy.budget.minutes_per_attempt > MAX_MINUTES_PER_ATTEMPT
    {
        return Err(domain(
            "linear_policy_bounds",
            "policy",
            "Linear intake policy is incomplete or exceeds a reviewed bound",
        ));
    }
    for state_type in &policy.state_types {
        if !ADMISSIBLE_STATE_TYPES.contains(&state_type.as_str()) {
            return Err(domain(
                "linear_policy_state_type",
                "policy.state_types",
                "Linear state_types may only contain open workflow state types (triage, backlog, unstarted, started)",
            ));
        }
    }
    if policy.state_names.len() > MAX_FILTER_ENTRIES
        || policy
            .state_names
            .iter()
            .any(|name| !valid_filter_value(name))
    {
        return Err(domain(
            "linear_policy_state_names",
            "policy.state_names",
            "Linear state_names filter is malformed or exceeds its bound",
        ));
    }
    if policy.labels.len() > MAX_FILTER_ENTRIES
        || policy.labels.iter().any(|label| !valid_filter_value(label))
    {
        return Err(domain(
            "linear_policy_labels",
            "policy.labels",
            "Linear labels filter is malformed or exceeds its bound",
        ));
    }
    if policy.exclude_labels.len() > MAX_FILTER_ENTRIES
        || policy
            .exclude_labels
            .iter()
            .any(|label| !valid_filter_value(label))
    {
        return Err(domain(
            "linear_policy_exclude_labels",
            "policy.exclude_labels",
            "Linear exclude_labels filter is malformed or exceeds its bound",
        ));
    }
    let mut obligation_ids = BTreeSet::new();
    for obligation in &policy.acceptance {
        if !bounded_identifier(&obligation.id, 128)
            || obligation.statement.trim().is_empty()
            || obligation.statement.len() > MAX_OBLIGATION_BYTES
            || obligation.statement.contains('\0')
            || !obligation_ids.insert(obligation.id.as_str())
        {
            return Err(domain(
                "linear_policy_acceptance",
                "policy.acceptance",
                "Linear acceptance obligations are empty, oversized, or duplicated",
            ));
        }
    }
    for path in &policy.permitted_paths {
        if !valid_relative_path(path) {
            return Err(domain(
                "linear_policy_path",
                "policy.permitted_paths",
                "Linear permitted path must be repository-relative without traversal",
            ));
        }
    }
    for effect in &policy.permitted_effects {
        if !bounded_identifier(effect, 64) {
            return Err(domain(
                "linear_policy_effect",
                "policy.permitted_effects",
                "Linear permitted effect is empty or malformed",
            ));
        }
    }
    Ok(())
}

/// Preflight a Linear intake policy and enrollment using one synthetic probe issue
/// against an empty in-memory [`WorkLedger`], without network or SQLite access.
pub fn check_linear_policy(
    policy: &LinearIntakePolicy,
    enrollment: &Enrollment,
) -> PortResult<LinearPolicyCheck> {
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
    WorkLedger::default().admit(&work, None, enrollment)?;
    Ok(LinearPolicyCheck {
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
        && value.len() <= MAX_FILTER_VALUE_BYTES
        && !value.chars().any(char::is_control)
}

fn valid_relative_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains("**"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample_policy() -> LinearIntakePolicy {
        LinearIntakePolicy {
            repository: "onixresearch/kiln".to_owned(),
            project: "kiln".to_owned(),
            actor: "operator".to_owned(),
            team_key: Some("ENG".to_owned()),
            team_id: None,
            state_types: BTreeSet::from(["unstarted".to_owned(), "started".to_owned()]),
            state_names: BTreeSet::new(),
            labels: BTreeSet::new(),
            exclude_labels: BTreeSet::new(),
            base: None,
            base_branch: Some("main".to_owned()),
            requested_outcome: "implement the admitted Linear issue".to_owned(),
            acceptance: vec![AcceptanceObligation {
                id: "accepted".to_owned(),
                statement: "verified by canonical Kiln checks".to_owned(),
            }],
            dependencies: Vec::new(),
            permitted_paths: vec!["crates".to_owned()],
            permitted_effects: BTreeSet::from(["write_source".to_owned()]),
            verification_profile: ContentId::from_blake3_hex("b".repeat(64))
                .unwrap_or_else(|_| unreachable!()),
            budget: WorkBudget {
                attempts: 2,
                minutes_per_attempt: 60,
            },
            terminal_policy: TerminalPolicy::VerifiedPullRequest,
            priority_map: LinearPriorityMap::default(),
        }
    }

    #[test]
    fn priority_map_maps_zero_through_four_and_rejects_out_of_range() {
        let map = LinearPriorityMap::default();
        assert_eq!(map.map(0), Ok(10));
        assert_eq!(map.map(1), Ok(100));
        assert_eq!(map.map(2), Ok(75));
        assert_eq!(map.map(3), Ok(50));
        assert_eq!(map.map(4), Ok(25));
        assert!(map.map(5).is_err());
        assert!(map.map(255).is_err());
    }

    #[test]
    fn policy_check_admits_valid_and_refuses_unenrolled_or_malformed() {
        let enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        let policy = sample_policy();
        let check = check_linear_policy(&policy, &enrollment).unwrap_or_else(|_| unreachable!());
        assert_eq!(check.policy, "admitted");
        assert_eq!(check.repository, "onixresearch/kiln");

        // Missing both team_key and team_id.
        let mut no_team = policy.clone();
        no_team.team_key = None;
        no_team.team_id = None;
        assert!(check_linear_policy(&no_team, &enrollment).is_err());

        // Terminal state in state_types is refused.
        let mut closed_state = policy.clone();
        closed_state.state_types.insert("completed".to_owned());
        assert!(check_linear_policy(&closed_state, &enrollment).is_err());

        // Path traversal refused.
        let mut escaping = policy.clone();
        escaping.permitted_paths = vec!["../escape".to_owned()];
        assert!(check_linear_policy(&escaping, &enrollment).is_err());

        // Unenrolled repository refused.
        let other_enrollment = Enrollment {
            repositories: BTreeSet::from(["onixresearch/other".to_owned()]),
            actors: BTreeSet::from(["operator".to_owned()]),
        };
        assert!(check_linear_policy(&policy, &other_enrollment).is_err());
    }
}
