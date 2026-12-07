#[test]
fn review_profile_agent_metadata_must_name_a_declared_agent_with_bounded_text()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let mut profile = fixture.profile.clone();
    profile.agent_principals = vec![crate::codereview::env::BOB.into()];
    profile.agent_metadata.insert(
        crate::codereview::env::BOB.into(),
        kiln_review_core::change_review::AgentIdentity {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        },
    );
    profile.admit()?;
    profile.agent_metadata.clear();
    profile.agent_metadata.insert(
        crate::codereview::env::CAROL.into(),
        kiln_review_core::change_review::AgentIdentity {
            harness: "omp".into(),
            model: None,
        },
    );
    assert!(profile.admit().is_err());
    profile.agent_metadata.clear();
    for harness in [String::new(), " omp".into(), "omp ".into()] {
        profile.agent_metadata.insert(
            crate::codereview::env::BOB.into(),
            kiln_review_core::change_review::AgentIdentity {
                harness,
                model: None,
            },
        );
        assert!(profile.admit().is_err());
    }
    Ok(())
}

#[test]
fn merging_access_agent_metadata_is_deduplicated_and_conflict_checked()
-> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let mut profile = fixture.profile.clone();
    let identity = kiln_review_core::change_review::AgentIdentity {
        harness: "omp".into(),
        model: Some("deepseek".into()),
    };
    profile.merge_agent(crate::codereview::env::BOB.into(), identity.clone())?;
    profile.merge_agent(crate::codereview::env::BOB.into(), identity.clone())?;
    assert_eq!(
        profile.agent_principals,
        vec![crate::codereview::env::BOB.to_string()]
    );
    assert_eq!(
        profile.agent_metadata.get(crate::codereview::env::BOB),
        Some(&identity)
    );
    assert!(
        profile
            .merge_agent(
                crate::codereview::env::BOB.into(),
                kiln_review_core::change_review::AgentIdentity {
                    harness: "other".into(),
                    model: None,
                },
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn review_detail_reports_binding_agent_votes() -> crate::codereview::env::TestResult {
    let mut fixture = crate::codereview::env::Fixture::new()?;
    fixture.profile.agent_principals = vec![crate::codereview::env::BOB.into()];
    fixture.profile.policy.agent_votes = kiln_review_core::change_review::AgentVotes::Binding;
    let workspace = fixture.workspace()?;
    let change = crate::codereview::rpc::create(&workspace, &fixture, "binding-create")?;
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "binding-reviewer",
            action: serde_json::json!({"type": "set_reviewer", "principal": crate::codereview::env::BOB, "role": "reviewer"}),
            actor: crate::codereview::env::ALICE,
            ci: &[],
        },
    )?;
    let change = crate::codereview::rpc::change_after(
        &workspace,
        &change,
        crate::codereview::rpc::Step {
            request: "binding-approval",
            action: serde_json::json!({"type": "vote", "value": "approve"}),
            actor: crate::codereview::env::BOB,
            ci: &[],
        },
    )?;
    let full =
        crate::codereview::rpc::detail(&workspace, &change, crate::codereview::env::ALICE, &[])?;
    assert_eq!(
        crate::codereview::rpc::field(&full, "/agent_votes")?,
        &serde_json::json!("binding")
    );
    Ok(())
}

fn ownership_rule(id: &str, project: &str) -> kiln_review_core::change_review::OwnershipRule {
    kiln_review_core::change_review::OwnershipRule {
        id: id.into(),
        paths: vec!["src/**".into()],
        owners: [crate::codereview::env::BOB.into()].into_iter().collect(),
        teams: std::collections::BTreeSet::new(),
        target_refs: std::collections::BTreeSet::new(),
        project: Some(project.into()),
        interface: vec!["src/**".into()],
        required_evidence: Vec::new(),
        approval: std::collections::BTreeMap::new(),
    }
}

#[test]
fn service_rejects_ownership_links_to_unknown_projects() -> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let service = crate::codereview::env::monorepo_service(&fixture)?;
    let mut unknown_rule = fixture.profile.clone();
    unknown_rule
        .policy
        .ownership
        .rules
        .push(ownership_rule("api", "unknown"));
    assert!(
        kiln_web_service::code_review::Workspace::for_service(Some(unknown_rule), &service)
            .is_err()
    );
    let mut unknown_dependents = fixture.profile.clone();
    unknown_dependents
        .policy
        .ownership
        .dependents
        .insert("unknown".into(), std::collections::BTreeSet::new());
    assert!(
        kiln_web_service::code_review::Workspace::for_service(Some(unknown_dependents), &service)
            .is_err()
    );
    let mut known = fixture.profile.clone();
    known
        .policy
        .ownership
        .rules
        .push(ownership_rule("known", "project"));
    let mut unknown_evidence = known.clone();
    assert!(kiln_web_service::code_review::Workspace::for_service(Some(known), &service).is_ok());
    unknown_evidence
        .policy
        .ownership
        .rules
        .first_mut()
        .ok_or("fixture rule")?
        .required_evidence
        .push(kiln_review_core::change_review::OwnershipEvidence {
            kind: kiln_review_core::change_review::OwnershipEvidenceKind::ProjectCi,
            project: "unknown".into(),
        });
    assert!(
        kiln_web_service::code_review::Workspace::for_service(Some(unknown_evidence), &service)
            .is_err()
    );
    Ok(())
}

#[test]
fn agent_thread_outcome_window_is_read_only_and_bounded() -> crate::codereview::env::TestResult {
    let fixture = crate::codereview::env::Fixture::new()?;
    let workspace = fixture.workspace()?;
    let response = crate::codereview::rpc::get(
        &workspace,
        "/api/code-review/agent-thread-outcomes?start_ms=0&end_ms=1000",
        crate::codereview::env::ALICE,
        &[],
    );
    assert_eq!(response.status, 200);
    let value = crate::codereview::rpc::value(&response)?;
    assert_eq!(
        value.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.code-review.agent-thread-outcomes.v1")
    );
    assert_eq!(
        crate::codereview::rpc::get(
            &workspace,
            "/api/code-review/agent-thread-outcomes?start_ms=1000&end_ms=0",
            crate::codereview::env::ALICE,
            &[],
        )
        .status,
        400
    );
    Ok(())
}
