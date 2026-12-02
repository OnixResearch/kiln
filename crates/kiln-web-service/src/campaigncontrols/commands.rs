const MAX_COMMAND_BYTES: usize = 16 * 1024;

fn start_intent(
    profile: &super::cfg::Profile,
    grant: &super::cfg::Grant,
    definition_identity: kiln_core::types::ContentId,
) -> Result<kiln_implementer::campaign::OperatorIntent, super::ControlResponse> {
    let loaded = super::cfg::read_definitions(profile)
        .map_err(|_| super::failure(503, "campaign_controls_unavailable"))?;
    let definition = loaded
        .into_iter()
        .find(|definition| definition.identity == definition_identity)
        .ok_or_else(|| super::failure(409, "campaign_definition_changed"))?;
    super::codec::authorize(
        grant,
        &definition.contract.campaign_id,
        kiln_implementer::campaign::OperatorCommandKind::Start,
    )?;
    if definition.unsupported_goal() {
        return Err(super::failure(409, "campaign_endpoint_unsupported"));
    }
    Ok(kiln_implementer::campaign::OperatorIntent::Start {
        contract: definition.contract,
    })
}

fn verify_review_audience(
    profile: &super::cfg::Profile,
    grant: &super::cfg::Grant,
    campaign_id: &str,
    decision_identity: &kiln_core::types::ContentId,
) -> Result<(), super::ControlResponse> {
    let observation =
        kiln_implementer::campaign::CampaignObservation::open(&profile.campaign_database)
            .map_err(|_| super::failure(503, "campaign_store_unavailable"))?;
    let (state, _) = observation
        .inspect(campaign_id)
        .map_err(|_| super::failure(503, "campaign_store_unavailable"))?
        .ok_or_else(|| super::failure(404, "campaign_not_found"))?;
    let decision = state
        .decisions
        .get(decision_identity)
        .ok_or_else(|| super::failure(404, "campaign_decision_unknown"))?;
    if decision.kind == kiln_core::implementation::campaign::DecisionKind::RequiredReview
        && !grant.in_audience(super::queue::required_reviews(&state, &decision.member))
    {
        return Err(super::denied("campaign_command_denied"));
    }
    Ok(())
}

fn lifecycle_intent(
    grant: &super::cfg::Grant,
    campaign_id: String,
    expected_version: u64,
    kind: kiln_implementer::campaign::OperatorCommandKind,
) -> Result<kiln_implementer::campaign::OperatorIntent, super::ControlResponse> {
    super::codec::authorize(grant, &campaign_id, kind)?;
    match kind {
        kiln_implementer::campaign::OperatorCommandKind::Continue => {
            Ok(kiln_implementer::campaign::OperatorIntent::Continue {
                campaign_id,
                expected_version,
            })
        }
        kiln_implementer::campaign::OperatorCommandKind::Pause => {
            Ok(kiln_implementer::campaign::OperatorIntent::Pause {
                campaign_id,
                expected_version,
            })
        }
        kiln_implementer::campaign::OperatorCommandKind::Cancel => {
            Ok(kiln_implementer::campaign::OperatorIntent::Cancel {
                campaign_id,
                expected_version,
            })
        }
        kiln_implementer::campaign::OperatorCommandKind::Start
        | kiln_implementer::campaign::OperatorCommandKind::IssueDecision
        | kiln_implementer::campaign::OperatorCommandKind::ResolveDecision => {
            Err(super::failure(400, "campaign_command_invalid"))
        }
    }
}

fn decision_intent(
    profile: &super::cfg::Profile,
    grant: &super::cfg::Grant,
    body: super::codec::CommandBody,
) -> Result<kiln_implementer::campaign::OperatorIntent, super::ControlResponse> {
    match body {
        super::codec::CommandBody::IssueDecision {
            campaign_id,
            expected_version,
            decision_identity,
            ..
        } => {
            super::codec::authorize(
                grant,
                &campaign_id,
                kiln_implementer::campaign::OperatorCommandKind::IssueDecision,
            )?;
            Ok(kiln_implementer::campaign::OperatorIntent::IssueDecision {
                campaign_id,
                expected_version,
                identity: decision_identity,
            })
        }
        super::codec::CommandBody::ResolveDecision {
            campaign_id,
            expected_version,
            decision_identity,
            work_identity,
            policy_identity,
            candidate_identity,
            answer,
            ..
        } => {
            super::codec::authorize(
                grant,
                &campaign_id,
                kiln_implementer::campaign::OperatorCommandKind::ResolveDecision,
            )?;
            verify_review_audience(profile, grant, &campaign_id, &decision_identity)?;
            Ok(
                kiln_implementer::campaign::OperatorIntent::ResolveDecision {
                    campaign_id,
                    expected_version,
                    identity: decision_identity,
                    work_identity,
                    policy_identity,
                    candidate_identity,
                    answer,
                },
            )
        }
        super::codec::CommandBody::Start { .. }
        | super::codec::CommandBody::Continue { .. }
        | super::codec::CommandBody::Pause { .. }
        | super::codec::CommandBody::Cancel { .. } => {
            Err(super::failure(400, "campaign_command_invalid"))
        }
    }
}

/// Turn an authorized command into an owner intent, or refuse it before the
/// owner is reached.
fn intent(
    profile: &super::cfg::Profile,
    grant: &super::cfg::Grant,
    body: super::codec::CommandBody,
) -> Result<kiln_implementer::campaign::OperatorIntent, super::ControlResponse> {
    match body {
        super::codec::CommandBody::Start {
            definition_identity,
            ..
        } => start_intent(profile, grant, definition_identity),
        super::codec::CommandBody::Continue {
            campaign_id,
            expected_version,
            ..
        } => lifecycle_intent(
            grant,
            campaign_id,
            expected_version,
            kiln_implementer::campaign::OperatorCommandKind::Continue,
        ),
        super::codec::CommandBody::Pause {
            campaign_id,
            expected_version,
            ..
        } => lifecycle_intent(
            grant,
            campaign_id,
            expected_version,
            kiln_implementer::campaign::OperatorCommandKind::Pause,
        ),
        super::codec::CommandBody::Cancel {
            campaign_id,
            expected_version,
            ..
        } => lifecycle_intent(
            grant,
            campaign_id,
            expected_version,
            kiln_implementer::campaign::OperatorCommandKind::Cancel,
        ),
        other @ (super::codec::CommandBody::IssueDecision { .. }
        | super::codec::CommandBody::ResolveDecision { .. }) => {
            decision_intent(profile, grant, other)
        }
    }
}

// r[impl kiln.implementation.campaign.controls]
// r[impl kiln.implementation.campaign.controls.scenario.conflict]
pub(super) fn command(
    profile: &super::cfg::Profile,
    request: &super::ControlRequest<'_>,
) -> super::ControlResponse {
    if request.body.len() > MAX_COMMAND_BYTES {
        return super::failure(400, "campaign_command_invalid");
    }
    let Ok(body) = serde_json::from_slice::<super::codec::CommandBody>(request.body) else {
        return super::failure(400, "campaign_command_invalid");
    };
    let request_id = body.request_id().to_owned();
    if !kiln_implementer::campaign::valid_request_id(&request_id) {
        return super::failure(400, "campaign_command_invalid");
    }
    let Some(grant) = profile.grant(request.principal, request.now_ms) else {
        return super::denied("campaign_command_denied");
    };
    let intent = match intent(profile, grant, body) {
        Ok(intent) => intent,
        Err(response) => return response,
    };
    let Ok(mut store) = kiln_implementer::campaign::CampaignStore::open(&profile.campaign_database)
    else {
        return super::failure(503, "campaign_store_unavailable");
    };
    match store.apply_operator(kiln_implementer::campaign::OperatorCommand {
        request_id,
        actor: request.principal.to_owned(),
        intent,
    }) {
        Ok(kiln_implementer::campaign::AppliedCommand { outcome, replayed }) => super::respond(
            200,
            &super::codec::CommandResult {
                schema: super::RESULT_SCHEMA,
                request_id: &outcome.request_id,
                replayed,
                actor: &outcome.actor,
                command: outcome.command,
                campaign_id: &outcome.campaign_id,
                store_version: outcome.store_version,
                admission: outcome.admission,
                decision: outcome.decision.as_ref(),
                non_claims: super::NON_CLAIMS,
            },
        ),
        Err(kiln_implementer::campaign::OperatorFailure::Invalid(_)) => {
            super::failure(400, "campaign_command_invalid")
        }
        Err(kiln_implementer::campaign::OperatorFailure::Missing) => {
            super::failure(404, "campaign_not_found")
        }
        Err(kiln_implementer::campaign::OperatorFailure::Stale { .. }) => {
            super::failure(409, "campaign_version_conflict")
        }
        Err(kiln_implementer::campaign::OperatorFailure::RequestConflict) => {
            super::failure(409, "campaign_request_conflict")
        }
        Err(kiln_implementer::campaign::OperatorFailure::Refused { code, .. }) => {
            super::codec::refused(&code)
        }
        Err(kiln_implementer::campaign::OperatorFailure::RetentionExhausted) => {
            super::failure(503, "campaign_command_retention_exhausted")
        }
        Err(kiln_implementer::campaign::OperatorFailure::Storage(_)) => {
            super::failure(503, "campaign_store_unavailable")
        }
    }
}
