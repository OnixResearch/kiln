use super::*;

fn selected_typed_check_fixture() -> ReviewResult<(ReviewState, Facts)> {
    let (mut state, mut facts) = setup()?;
    facts.policy.as_mut().required()?.required_checks = vec![CheckRequirement {
        kind: "property".into(),
        name: Some("property-suite".into()),
    }];
    facts.ci.first_mut().required()?.checks = vec![CiCheck {
        name: "property-suite".into(),
        kind: "property".into(),
        outcome: "pass".into(),
        artifact_digest: None,
    }];
    vote(&mut state, &mut facts, "bob", VoteValue::Approve)?;
    Ok((state, facts))
}

// r[verify kiln.review.checks]
#[test]
fn required_typed_checks_follow_the_latest_selected_run_and_actual_outcome() -> ReviewResult<()> {
    let (state, mut facts) = selected_typed_check_fixture()?;
    assert!(checklist(&state, "c", &facts)?.ready);
    let passing = facts.ci.first().required()?.clone();
    facts.ci.push(CiFact {
        run_id: "new-selected-run".into(),
        ordinal: passing.ordinal + 1,
        checks: Vec::new(),
        ..passing.clone()
    });
    let current = checklist(&state, "c", &facts)?;
    assert!(!evidence_item(&current, "checks")?);
    assert!(!current.ready);
    assert_eq!(current.ci_run.as_deref(), Some("new-selected-run"));
    assert!(
        current
            .items
            .iter()
            .find(|item| item.key == "checks")
            .required()?
            .detail
            .contains("new-selected-run")
    );
    for outcome in ["fail", "skipped", "cancelled", "unknown", ""] {
        let mut check = passing.checks.first().required()?.clone();
        check.outcome = outcome.into();
        facts.ci.last_mut().required()?.checks = vec![check];
        assert!(
            !evidence_item(&checklist(&state, "c", &facts)?, "checks")?,
            "outcome {outcome}"
        );
    }
    facts.ci.last_mut().required()?.checks = passing.checks;
    let current = checklist(&state, "c", &facts)?;
    assert!(current.ready);
    assert_eq!(current.ci_run.as_deref(), Some("new-selected-run"));
    facts
        .ci
        .last_mut()
        .required()?
        .checks
        .first_mut()
        .required()?
        .name = "other-suite".into();
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    Ok(())
}

// r[verify kiln.review.checks]
#[test]
fn required_typed_checks_reject_every_ineligible_fact_even_with_a_matching_pass() -> ReviewResult<()>
{
    for variant in 0..10 {
        let (state, mut facts) = selected_typed_check_fixture()?;
        facts.ci_required = Some(vec![CiRequirement {
            project: "project".into(),
            scope_identity: Some("current-scope".into()),
        }]);
        facts.ci.first_mut().required()?.scope_identity = Some("current-scope".into());
        let mut other = facts.ci.first().required()?.clone();
        other.run_id = "matching-but-ineligible".into();
        other.ordinal += 1;
        facts.ci.first_mut().required()?.checks.clear();
        match variant {
            0 => other.project = "other-project".into(),
            1 => other.scope_identity = Some("old-scope".into()),
            2 => other.clean = false,
            3 => other.full_run = false,
            4 => other.run_id.clear(),
            5 => other.success = false,
            6 => other.terminal = false,
            7 => {
                other.untrusted = Some(crate::untrusted::UntrustedSummary {
                    state: crate::untrusted::UntrustedState::Approved,
                    reason: crate::untrusted::UntrustedReason::Fork,
                    pull_request: 7,
                    head_repository: "outside/source".into(),
                    source_commit: other.revision.clone(),
                    approved_by: Some("Operator".into()),
                    approved_by_id: Some("operator".into()),
                    approved_commit: Some(other.revision.clone()),
                    approved_at_ms: Some(1),
                    counts_for_required_ci: false,
                    superseded_by: None,
                });
            }
            8 => other.repository = "other-repository".into(),
            _ => other.revision = "other-candidate".into(),
        }
        facts.ci.push(other);
        assert!(
            !evidence_item(&checklist(&state, "c", &facts)?, "checks")?,
            "variant {variant}"
        );
    }
    Ok(())
}

// r[verify kiln.review.checks]
#[test]
fn monorepo_typed_checks_belong_to_the_selected_review_project_and_scope() -> ReviewResult<()> {
    let (state, mut facts) = selected_typed_check_fixture()?;
    facts.ci.first_mut().required()?.scope_identity = Some("review-scope".into());
    let primary = facts.ci.first().required()?.clone();
    facts.ci_required = Some(vec![
        CiRequirement {
            project: "project".into(),
            scope_identity: Some("review-scope".into()),
        },
        CiRequirement {
            project: "api".into(),
            scope_identity: Some("api-scope".into()),
        },
    ]);
    facts.ci.push(CiFact {
        project: "api".into(),
        scope_identity: Some("api-scope".into()),
        run_id: "api-selected-run".into(),
        ordinal: primary.ordinal + 1,
        checks: Vec::new(),
        ..primary.clone()
    });
    let selected = checklist(&state, "c", &facts)?;
    assert!(selected.ready);
    assert_eq!(selected.ci_run.as_deref(), Some(primary.run_id.as_str()));
    facts.ci.first_mut().required()?.checks.clear();
    facts.ci.last_mut().required()?.checks = primary.checks.clone();
    assert!(!evidence_item(&checklist(&state, "c", &facts)?, "checks")?);
    facts.ci.first_mut().required()?.checks = primary.checks.clone();
    facts
        .ci_required
        .as_mut()
        .required()?
        .first_mut()
        .required()?
        .scope_identity = Some("next-review-scope".into());
    let stale = checklist(&state, "c", &facts)?;
    assert!(!evidence_item(&stale, "checks")?);
    assert_eq!(stale.ci_run.as_deref(), Some("api-selected-run"));
    facts.ci.push(CiFact {
        scope_identity: Some("next-review-scope".into()),
        run_id: "current-review-run".into(),
        ordinal: primary.ordinal + 2,
        ..primary
    });
    let current = checklist(&state, "c", &facts)?;
    assert!(current.ready);
    assert_eq!(current.ci_run.as_deref(), Some("current-review-run"));
    assert!(
        current
            .items
            .iter()
            .find(|item| item.key == "checks")
            .required()?
            .detail
            .contains("current-review-run")
    );
    Ok(())
}

#[test]
fn legacy_principal_only_attestation_deserializes() {
    let mut value = serde_json::to_value(revision("c-r1", 1, "commit-c"))
        .unwrap_or_else(|error| unreachable!("fixture failed: {error}"));
    value
        .as_object_mut()
        .unwrap_or_else(|| unreachable!("fixture serialized object"))
        .insert("submitted_by".into(), serde_json::json!("alice"));
    let decoded: Revision = serde_json::from_value(value)
        .unwrap_or_else(|error| unreachable!("fixture failed: {error}"));
    let attested = decoded
        .submitted_by
        .unwrap_or_else(|| unreachable!("legacy attestation missing"));
    assert_eq!(attested.principal, "alice");
    assert!(attested.agent.is_none());
}

#[test]
fn agent_search_filters_current_revision_attestation() -> ReviewResult<()> {
    let (mut state, _facts) = setup()?;
    state
        .changes
        .get_mut("c")
        .required()?
        .revisions
        .first_mut()
        .required()?
        .submitted_by = Some(AttestedSubmission {
        principal: "alice".into(),
        agent: Some(AgentIdentity {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        }),
    });
    let query = |agent| SearchQuery {
        kind: SearchKind::All,
        text: String::new(),
        status: None,
        advisory: None,
        agent,
        agent_harness: None,
        agent_model: None,
    };
    // r[verify kiln.review.agent.search.scenario.attested]
    assert_eq!(search(&state, "alice", &query(Some(true))).len(), 1);
    assert!(search(&state, "alice", &query(Some(false))).is_empty());
    assert_eq!(search(&state, "alice", &query(None)).len(), 1);
    let by_harness = |harness: &str| SearchQuery {
        kind: SearchKind::All,
        text: String::new(),
        status: None,
        advisory: None,
        agent: Some(true),
        agent_harness: Some(harness.into()),
        agent_model: None,
    };
    // r[verify kiln.review.agent.search.scenario.harness]
    assert_eq!(search(&state, "alice", &by_harness("omp")).len(), 1);
    assert!(search(&state, "alice", &by_harness("other")).is_empty());
    let by_model = |model: &str| SearchQuery {
        kind: SearchKind::All,
        text: String::new(),
        status: None,
        advisory: None,
        agent: Some(true),
        agent_harness: None,
        agent_model: Some(model.into()),
    };
    assert_eq!(search(&state, "alice", &by_model("deepseek")).len(), 1);
    assert!(search(&state, "alice", &by_model("other")).is_empty());
    state
        .changes
        .get_mut("c")
        .required()?
        .revisions
        .first_mut()
        .required()?
        .submitted_by
        .as_mut()
        .required()?
        .agent
        .as_mut()
        .required()?
        .model = None;
    assert!(search(&state, "alice", &by_model("deepseek")).is_empty());
    Ok(())
}

#[test]
fn agent_saved_query_fields_are_optional_and_round_trip() -> ReviewResult<()> {
    let base = SearchQuery {
        kind: SearchKind::All,
        text: String::new(),
        status: None,
        advisory: None,
        agent: None,
        agent_harness: None,
        agent_model: None,
    };
    let base = serde_json::to_string(&base).ok().required()?;
    assert!(!base.contains("agent_harness"));
    assert!(!base.contains("agent_model"));
    let filtered = SearchQuery {
        kind: SearchKind::All,
        text: String::new(),
        status: None,
        advisory: None,
        agent: Some(true),
        agent_harness: Some("omp".into()),
        agent_model: Some("deepseek".into()),
    };
    let encoded = serde_json::to_string(&filtered).ok().required()?;
    assert_eq!(
        serde_json::from_str::<SearchQuery>(&encoded)
            .ok()
            .required()?,
        filtered
    );
    Ok(())
}
