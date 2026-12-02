#[derive(serde::Serialize)]
struct InboxDecision<'a> {
    identity: &'a kiln_core::types::ContentId,
    member: &'a str,
    category: &'a kiln_core::implementation::campaign::DecisionKind,
    state: &'a kiln_core::implementation::campaign::DecisionRequestState,
    question: &'a str,
    options: &'a [String],
    recommendation: Option<&'a str>,
    work_identity: Option<&'a kiln_core::types::ContentId>,
    policy_identity: &'a kiln_core::types::ContentId,
    candidate_identity: Option<&'a kiln_core::types::ContentId>,
    decision_revision: Option<&'a str>,
    priority: u8,
    created_ms: u64,
    pending_reason: Option<&'a str>,
    resolved_answer: Option<&'a str>,
    active_effort_ms: Option<u64>,
    /// `current`, `changed` or `member_unobserved`.
    scope: &'static str,
    review_roles: &'a [String],
    actions: Vec<&'static str>,
}

#[derive(serde::Serialize)]
struct Inbox<'a> {
    schema: &'static str,
    campaign_id: &'a str,
    store_version: u64,
    campaign_identity: String,
    principal: &'a str,
    admission: kiln_implementer::campaign::AdmissionState,
    operations: Vec<kiln_implementer::campaign::OperatorCommandKind>,
    grant_expires_at_ms: Option<u64>,
    decisions: Vec<InboxDecision<'a>>,
    non_claims: [&'static str; 4],
}

const fn state_rank(state: &kiln_core::implementation::campaign::DecisionRequestState) -> u8 {
    match state {
        kiln_core::implementation::campaign::DecisionRequestState::Outstanding => 0,
        kiln_core::implementation::campaign::DecisionRequestState::Unissued => 1,
        kiln_core::implementation::campaign::DecisionRequestState::Resolved => 2,
        kiln_core::implementation::campaign::DecisionRequestState::Expired => 3,
    }
}

pub(super) fn required_reviews<'a>(
    state: &'a kiln_core::implementation::campaign::CampaignState,
    member: &str,
) -> &'a [String] {
    state
        .contract
        .members
        .iter()
        .find(|binding| {
            kiln_core::implementation::campaign::selector_key(&binding.selector) == member
        })
        .map_or(&[], |binding| binding.required_reviews.as_slice())
}

fn open_operations(
    grant: Option<&super::cfg::Grant>,
    state: &kiln_core::implementation::campaign::CampaignState,
) -> Vec<kiln_implementer::campaign::OperatorCommandKind> {
    let Some(grant) = grant else {
        return Vec::new();
    };
    let campaign = &state.contract.campaign_id;
    let outstanding = state
        .decisions
        .values()
        .filter(|req| {
            req.state == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
        })
        .count();
    let admission = kiln_implementer::campaign::AdmissionState::of(state);
    kiln_implementer::campaign::OperatorCommandKind::ALL
        .into_iter()
        .filter(|command| grant.permits(campaign, *command))
        .filter(|command| match command {
            kiln_implementer::campaign::OperatorCommandKind::Start => false,
            kiln_implementer::campaign::OperatorCommandKind::Continue => {
                admission == kiln_implementer::campaign::AdmissionState::Paused
            }
            kiln_implementer::campaign::OperatorCommandKind::Pause => {
                admission == kiln_implementer::campaign::AdmissionState::Open
            }
            kiln_implementer::campaign::OperatorCommandKind::Cancel => {
                admission != kiln_implementer::campaign::AdmissionState::Cancelled
            }
            kiln_implementer::campaign::OperatorCommandKind::IssueDecision => admission
                == kiln_implementer::campaign::AdmissionState::Open
                && outstanding < usize::from(state.contract.max_outstanding_decisions)
                && state.decisions.values().any(|req| {
                    req.state == kiln_core::implementation::campaign::DecisionRequestState::Unissued
                }),
            kiln_implementer::campaign::OperatorCommandKind::ResolveDecision => {
                state.decisions.values().any(|req| {
                    req.state
                        == kiln_core::implementation::campaign::DecisionRequestState::Outstanding
                })
            }
        })
        .collect()
}

fn decision_actions(
    grant: Option<&super::cfg::Grant>,
    state: &kiln_core::implementation::campaign::CampaignState,
    operations: &[kiln_implementer::campaign::OperatorCommandKind],
    request: &kiln_core::implementation::campaign::HumanDecisionRequest,
    scope: &str,
) -> Vec<&'static str> {
    let Some(grant) = grant else {
        return Vec::new();
    };
    match request.state {
        kiln_core::implementation::campaign::DecisionRequestState::Outstanding
            if operations
                .contains(&kiln_implementer::campaign::OperatorCommandKind::ResolveDecision)
                && scope == "current"
                && (request.kind
                    != kiln_core::implementation::campaign::DecisionKind::RequiredReview
                    || grant.in_audience(required_reviews(state, &request.member))) =>
        {
            vec!["resolve"]
        }
        kiln_core::implementation::campaign::DecisionRequestState::Unissued
            if operations
                .contains(&kiln_implementer::campaign::OperatorCommandKind::IssueDecision) =>
        {
            vec!["issue"]
        }
        _ => Vec::new(),
    }
}

fn build_inbox_decision<'a>(
    state: &'a kiln_core::implementation::campaign::CampaignState,
    grant: Option<&super::cfg::Grant>,
    operations: &[kiln_implementer::campaign::OperatorCommandKind],
    request: &'a kiln_core::implementation::campaign::HumanDecisionRequest,
) -> InboxDecision<'a> {
    let scope = kiln_cairn_service::cairn_workspace::decision_scope(state, request);
    InboxDecision {
        identity: &request.identity,
        member: &request.member,
        category: &request.kind,
        state: &request.state,
        question: &request.question,
        options: &request.options,
        recommendation: request.recommendation.as_deref(),
        work_identity: request.work_identity.as_ref(),
        policy_identity: &request.policy_identity,
        candidate_identity: request.candidate_identity.as_ref(),
        decision_revision: request.decision_revision.as_deref(),
        priority: request.priority,
        created_ms: request.created_ms,
        pending_reason: request.pending_reason.as_deref(),
        resolved_answer: request.resolved_answer.as_deref(),
        active_effort_ms: request.active_effort_ms,
        scope,
        review_roles: if request.kind
            == kiln_core::implementation::campaign::DecisionKind::RequiredReview
        {
            required_reviews(state, &request.member)
        } else {
            &[]
        },
        actions: decision_actions(grant, state, operations, request, scope),
    }
}

// r[impl kiln.implementation.campaign.controls.scenario.decisions]
pub(super) fn inbox(
    profile: &super::cfg::Profile,
    request: &super::ControlRequest<'_>,
    campaign_id: &str,
) -> super::ControlResponse {
    let Ok(observation) =
        kiln_implementer::campaign::CampaignObservation::open(&profile.campaign_database)
    else {
        return super::failure(503, "campaign_store_unavailable");
    };
    let (state, store_version) = match observation.inspect(campaign_id) {
        Ok(Some(found)) => found,
        Ok(None) => return super::failure(404, "campaign_not_found"),
        Err(_) => return super::failure(503, "campaign_store_unavailable"),
    };
    let Ok(campaign_identity) =
        crate::inventory::campaign_projection::identify(&state, store_version)
    else {
        return super::failure(503, "campaign_controls_byte_bound");
    };
    let grant = (request.role == crate::engine::Role::Operator)
        .then(|| profile.grant(request.principal, request.now_ms))
        .flatten()
        .filter(|grant| grant.campaigns.iter().any(|id| id == campaign_id));
    let operations = open_operations(grant, &state);
    let mut requests: Vec<&kiln_core::implementation::campaign::HumanDecisionRequest> =
        state.decisions.values().collect();
    requests.sort_by(|a, b| {
        state_rank(&a.state)
            .cmp(&state_rank(&b.state))
            .then(b.priority.cmp(&a.priority))
            .then(a.created_ms.cmp(&b.created_ms))
            .then(a.identity.as_str().cmp(b.identity.as_str()))
    });
    let decisions = requests
        .into_iter()
        .map(|req| build_inbox_decision(&state, grant, &operations, req))
        .collect();
    super::respond(
        200,
        &Inbox {
            schema: super::INBOX_SCHEMA,
            campaign_id,
            store_version,
            campaign_identity,
            principal: request.principal,
            admission: kiln_implementer::campaign::AdmissionState::of(&state),
            grant_expires_at_ms: grant.and_then(|grant| grant.not_after_ms),
            operations,
            decisions,
            non_claims: super::NON_CLAIMS,
        },
    )
}
