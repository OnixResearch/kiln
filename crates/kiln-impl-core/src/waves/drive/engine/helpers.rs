use alloc::string::ToString;

pub(super) fn is_terminal_for(
    stage: crate::waves::drive::schema::MemberStage,
    goal: crate::waves::drive::schema::CompletionGoal,
) -> bool {
    goal.reached_by(stage)
}

/// Canonical member key shared by admitted campaign owners and projections.
pub fn selector_key(
    selector: &crate::waves::drive::schema::MemberSelector,
) -> alloc::string::String {
    match selector {
        crate::waves::drive::schema::MemberSelector::WholeChange { change } => {
            alloc::format!("{change}/*")
        }
        crate::waves::drive::schema::MemberSelector::Tasks { change, tasks } => {
            alloc::format!("{change}/{}", tasks.join(","))
        }
    }
}

pub(super) fn member_key(value: &str) -> alloc::string::String {
    value.to_string()
}

pub(super) fn is_selector_valid(selector: &crate::waves::drive::schema::MemberSelector) -> bool {
    match selector {
        crate::waves::drive::schema::MemberSelector::WholeChange { change } => {
            is_valid_text(change)
        }
        crate::waves::drive::schema::MemberSelector::Tasks { change, tasks } => {
            is_valid_text(change)
                && !tasks.is_empty()
                && tasks.len() <= crate::waves::drive::schema::MAX_MEMBERS
                && tasks.iter().all(|t| is_valid_text(t))
                && tasks
                    .iter()
                    .collect::<alloc::collections::BTreeSet<_>>()
                    .len()
                    == tasks.len()
        }
    }
}

pub(super) fn is_valid_text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= crate::waves::drive::schema::MAX_ID_BYTES
        && !value.chars().any(char::is_control)
}

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

pub(super) fn decision(
    operation: crate::waves::drive::schema::CampaignOperation,
    member: Option<alloc::string::String>,
    reason: &str,
    owner: Option<alloc::string::String>,
    effect_intent: Option<crate::types::ContentId>,
) -> crate::waves::drive::schema::CampaignDecision {
    crate::waves::drive::schema::CampaignDecision {
        operation,
        member,
        reason: reason.to_string(),
        owner,
        effect_intent,
    }
}

pub(super) fn hold(
    operation: crate::waves::drive::schema::CampaignOperation,
    member: &str,
    reason: &str,
    owner: &str,
    effect_intent: Option<crate::types::ContentId>,
) -> crate::waves::drive::schema::model::MemberEvaluation {
    crate::waves::drive::schema::model::MemberEvaluation::Hold(decision(
        operation,
        Some(member.to_string()),
        reason,
        Some(owner.to_string()),
        effect_intent,
    ))
}

pub(super) fn deferred(
    operation: crate::waves::drive::schema::CampaignOperation,
    member: &str,
    reason: &str,
    owner: &str,
) -> crate::waves::drive::schema::model::MemberEvaluation {
    crate::waves::drive::schema::model::MemberEvaluation::Deferred(decision(
        operation,
        Some(member.to_string()),
        reason,
        Some(owner.to_string()),
        None,
    ))
}

/// An owner effect for one member. A writer claim waits while another active
/// attempt holds the repository's single writer slot; canonical admission
/// still makes the final claim decision.
pub(super) fn owner_action(
    operation: crate::waves::drive::schema::CampaignOperation,
    member: &str,
    reason: &str,
    is_writer_slot_free: bool,
) -> crate::waves::drive::schema::model::MemberEvaluation {
    if operation.requires_writer_claim() && !is_writer_slot_free {
        return deferred(
            crate::waves::drive::schema::CampaignOperation::Wait,
            member,
            "another active attempt holds this repository's single writer slot; canonical admission still decides the claim",
            "work-attempt-owner",
        );
    }
    crate::waves::drive::schema::model::MemberEvaluation::Action(decision(
        operation,
        Some(member.to_string()),
        reason,
        Some(operation.owner().to_string()),
        None,
    ))
}

/// Why an unresolved required review keeps its member waiting.
pub(super) fn review_wait(
    state: &crate::waves::drive::schema::DecisionRequestState,
) -> Option<&'static str> {
    match state {
        crate::waves::drive::schema::DecisionRequestState::Unissued => {
            Some("required review demand is retained but awaits an available shared review slot")
        }
        crate::waves::drive::schema::DecisionRequestState::Outstanding => {
            Some("required review response is outstanding; no successor may bypass it")
        }
        crate::waves::drive::schema::DecisionRequestState::Expired => {
            Some("required review expired unresolved; explicit review-owner action is required")
        }
        crate::waves::drive::schema::DecisionRequestState::Resolved => None,
    }
}
