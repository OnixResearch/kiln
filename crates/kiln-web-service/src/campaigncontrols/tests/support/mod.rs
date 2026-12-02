//! Shared fixtures for campaign control tests over real SQLite stores.

mod http;

pub(super) const CAMPAIGN: &str = "controlled";
pub(super) const MEMBER: &str = "change-a/*";
pub(super) const OPERATOR: &str = "local:operator";
pub(super) const NOW_MS: u64 = 1_000_000;
static NULL: serde_json::Value = serde_json::Value::Null;

pub(super) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(super) fn id(byte: char) -> Result<kiln_core::types::ContentId, String> {
    kiln_core::types::ContentId::from_blake3_hex(byte.to_string().repeat(64))
        .map_err(|e| format!("{e:?}"))
}

pub(super) fn at<'a>(value: &'a serde_json::Value, pointer: &str) -> &'a serde_json::Value {
    value.pointer(pointer).unwrap_or(&NULL)
}

pub(super) fn set(value: &mut serde_json::Value, pointer: &str, replacement: serde_json::Value) {
    if let Some(slot) = value.pointer_mut(pointer) {
        *slot = replacement;
    }
}

pub(super) fn contract(
    campaign_id: &str,
    goal: kiln_core::implementation::campaign::CompletionGoal,
) -> Result<kiln_core::implementation::campaign::CampaignContract, String> {
    Ok(kiln_core::implementation::campaign::CampaignContract {
        schema: kiln_core::implementation::campaign::CAMPAIGN_SCHEMA.into(),
        campaign_id: campaign_id.into(),
        revision: 1,
        repository: "repo".into(),
        members: vec![kiln_core::implementation::campaign::MemberBinding {
            selector: kiln_core::implementation::campaign::MemberSelector::WholeChange {
                change: "change-a".into(),
            },
            profile: kiln_core::implementation::campaign::WorkflowProfile::SpecDriven,
            profile_version: id('a')?,
            repository_instructions: id('b')?,
            policy: id('a')?,
            required_checks: vec!["acceptance".into()],
            required_reviews: vec!["maintainer".into()],
            integration_policy: id('a')?,
            goal,
            prerequisite_inclusion: false,
            context: Vec::new(),
        }],
        max_concurrency: 1,
        max_outstanding_decisions: 1,
        parent_budget_id: id('a')?,
        agent_definition: id('a')?,
        require_one_writer_per_repository: true,
    })
}

pub(super) fn verified(
    evidence: char,
) -> Result<kiln_core::implementation::campaign::MemberObservation, String> {
    Ok(kiln_core::implementation::campaign::MemberObservation {
        member: MEMBER.into(),
        stage: kiln_core::implementation::campaign::MemberStage::VerifiedCandidate,
        enumeration: kiln_core::implementation::campaign::EnumerationState::Complete,
        source_identity: Some(id('a')?),
        policy_identity: id('a')?,
        subject_identity: Some(id('a')?),
        integration_target_identity: None,
        profile_identity: id('a')?,
        dependencies: Vec::new(),
        remaining_obligations: std::collections::BTreeSet::new(),
        dependency_reason: None,
        canonical_work_key: Some(id('a')?),
        work_identity: Some(id('a')?),
        attempt_identity: None,
        attempt_fence: None,
        context_identity: None,
        native_context_identity: None,
        context_freshness: kiln_core::implementation::campaign::Freshness::NotApplicable,
        candidate_freshness: kiln_core::implementation::campaign::Freshness::Current,
        policy_freshness: kiln_core::implementation::campaign::Freshness::Current,
        verifier_freshness: kiln_core::implementation::campaign::Freshness::Current,
        target_freshness: kiln_core::implementation::campaign::Freshness::Unknown,
        evidence: vec![id(evidence)?],
        blockers: Vec::new(),
        required_checks_satisfied: true,
        required_reviews_satisfied: false,
        delivery_route_supported: Some(true),
        recovery: None,
        consumed_budget: 0,
        reserved_budget: 0,
        unknown_budget: 0,
        cancelled: false,
    })
}

fn decision(
    identity: char,
    kind: kiln_core::implementation::campaign::DecisionKind,
) -> Result<kiln_core::implementation::campaign::HumanDecisionRequest, String> {
    Ok(kiln_core::implementation::campaign::HumanDecisionRequest {
        identity: id(identity)?,
        kind,
        member: MEMBER.into(),
        work_identity: Some(id('a')?),
        decision_revision: None,
        policy_identity: id('a')?,
        candidate_identity: Some(id('c')?),
        state: kiln_core::implementation::campaign::DecisionRequestState::Outstanding,
        created_ms: 1,
        question: "Approve the verified candidate?".into(),
        options: vec!["approve".into(), "reject".into()],
        recommendation: Some("approve".into()),
        priority: 1,
        pending_reason: None,
        resolved_answer: None,
        active_effort_ms: None,
    })
}

pub(super) fn version(database: &std::path::Path) -> Result<u64, Box<dyn std::error::Error>> {
    let store = kiln_implementer::campaign::CampaignStore::open(database)?;
    store
        .version(CAMPAIGN)?
        .ok_or_else(|| "campaign version missing".into())
}

pub(super) fn seed(database: &std::path::Path) -> TestResult {
    let mut store = kiln_implementer::campaign::CampaignStore::open(database)?;
    store.start(contract(
        CAMPAIGN,
        kiln_core::implementation::campaign::CompletionGoal::VerifiedPullRequest,
    )?)?;
    store.observe(CAMPAIGN, version(database)?, verified('c')?)?;
    for (identity, kind) in [
        (
            'e',
            kiln_core::implementation::campaign::DecisionKind::RequiredReview,
        ),
        (
            'f',
            kiln_core::implementation::campaign::DecisionKind::Preference,
        ),
    ] {
        store.add_decision(CAMPAIGN, version(database)?, decision(identity, kind)?)?;
    }
    Ok(())
}

pub(super) fn all_commands() -> serde_json::Value {
    serde_json::json!([
        "start",
        "continue",
        "pause",
        "cancel",
        "issue_decision",
        "resolve_decision"
    ])
}

pub(super) fn grant(
    principal: &str,
    commands: serde_json::Value,
    roles: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "principal": principal,
        "campaigns": [CAMPAIGN, "previewed", "unsupported"],
        "commands": commands,
        "review_roles": roles,
    })
}

pub(super) fn write_profile(
    directory: &std::path::Path,
    database: &std::path::Path,
    grants: serde_json::Value,
    definitions: serde_json::Value,
) -> Result<std::path::PathBuf, std::io::Error> {
    let path = directory.join("controls.json");
    let profile = serde_json::json!({
        "schema": super::super::PROFILE_SCHEMA,
        "campaign_database": database,
        "grants": grants,
        "definitions": definitions,
    });
    std::fs::write(&path, profile.to_string())?;
    Ok(path)
}

pub(super) struct Fixture {
    pub(super) directory: tempfile::TempDir,
    pub(super) database: std::path::PathBuf,
    pub(super) profile: std::path::PathBuf,
    pub(super) controls: super::super::Controls,
}

pub(super) fn fixture(grants: serde_json::Value) -> Result<Fixture, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let database = directory.path().join("campaign.sqlite");
    seed(&database)?;
    let profile = write_profile(directory.path(), &database, grants, serde_json::json!([]))?;
    let controls = super::super::Controls::new(&profile, Some(&database))?;
    Ok(Fixture {
        directory,
        database,
        profile,
        controls,
    })
}

pub(super) fn call(
    controls: &super::super::Controls,
    method: &str,
    target: &str,
    body: &serde_json::Value,
    caller: (&str, crate::engine::Role),
) -> Result<(u16, serde_json::Value, Option<&'static str>), serde_json::Error> {
    http::call(controls, method, target, body, caller)
}

pub(super) fn code(value: &serde_json::Value) -> Option<&str> {
    http::code(value)
}

pub(super) fn inbox_as(
    controls: &super::super::Controls,
    principal: &str,
    role: crate::engine::Role,
) -> Result<(u16, serde_json::Value), serde_json::Error> {
    http::inbox_as(controls, principal, role)
}

pub(super) fn post(
    controls: &super::super::Controls,
    body: &serde_json::Value,
    principal: &str,
) -> Result<(u16, serde_json::Value, Option<&'static str>), serde_json::Error> {
    http::post(controls, body, principal)
}

pub(super) fn admission_command(
    command: &str,
    request_id: &str,
    expected_version: u64,
) -> serde_json::Value {
    http::admission_command(command, request_id, expected_version)
}

pub(super) fn answer(
    request_id: &str,
    expected_version: u64,
    decision: char,
) -> Result<serde_json::Value, String> {
    http::answer(request_id, expected_version, decision)
}

pub(super) fn decision_entry(
    inbox: &serde_json::Value,
    identity: char,
) -> Result<&serde_json::Value, String> {
    http::decision_entry(inbox, identity)
}
