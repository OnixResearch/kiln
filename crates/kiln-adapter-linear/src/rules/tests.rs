//! Unit tests for Linear intake policy and priority mapping.

pub(crate) fn sample_intake_policy() -> super::LinearIntakePolicy {
    super::LinearIntakePolicy {
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        actor: "operator".to_owned(),
        team_key: Some("ENG".to_owned()),
        team_id: None,
        state_types: std::collections::BTreeSet::from([
            "unstarted".to_owned(),
            "started".to_owned(),
        ]),
        state_names: std::collections::BTreeSet::new(),
        labels: std::collections::BTreeSet::new(),
        exclude_labels: std::collections::BTreeSet::new(),
        base: None,
        base_branch: Some("main".to_owned()),
        requested_outcome: "implement the admitted Linear issue".to_owned(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified by canonical Kiln checks".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile: kiln_core::types::ContentId::from_blake3_hex("b".repeat(64))
            .unwrap_or_else(|_| unreachable!()),
        budget: kiln_core::implementation::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority_map: super::LinearPriorityMap::standard(),
    }
}

#[test]
fn priority_map_maps_zero_through_four_and_rejects_out_of_range() {
    let map = super::LinearPriorityMap::standard();
    assert_eq!(map.map(0), Ok(10));
    assert_eq!(map.map(1), Ok(100));
    assert_eq!(map.map(2), Ok(75));
    assert_eq!(map.map(3), Ok(50));
    assert_eq!(map.map(4), Ok(25));
    assert!(map.map(5).is_err());
    assert!(map.map(255).is_err());
}

#[test]
fn preflight_admits_valid_and_refuses_unenrolled_or_malformed() {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let policy = sample_intake_policy();
    let check = super::check_linear_policy(&policy, &enrollment).unwrap_or_else(|_| unreachable!());
    assert_eq!(check.policy, "admitted");
    assert_eq!(check.repository, "onixresearch/kiln");

    let mut no_team = policy.clone();
    no_team.team_key = None;
    no_team.team_id = None;
    assert!(super::check_linear_policy(&no_team, &enrollment).is_err());

    let mut closed_state = policy.clone();
    closed_state.state_types.insert("completed".to_owned());
    assert!(super::check_linear_policy(&closed_state, &enrollment).is_err());

    let mut escaping = policy.clone();
    escaping.permitted_paths = vec!["../escape".to_owned()];
    assert!(super::check_linear_policy(&escaping, &enrollment).is_err());

    let other_enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/other".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    assert!(super::check_linear_policy(&policy, &other_enrollment).is_err());
}
