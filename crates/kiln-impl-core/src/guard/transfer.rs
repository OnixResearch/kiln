//! Queued interactive attempt move validation.

pub const MAX_DESTINATION_BYTES: usize = 128;

fn is_bounded_token(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveRequest {
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    /// Effect ID of the current reservation, not its reusable plan ID.
    pub reservation: crate::types::EffectId,
    pub destination: alloc::string::String,
}

impl MoveRequest {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.attempt.validate()?;
        if self.fence == 0
            || !is_bounded_token(&self.destination, MAX_DESTINATION_BYTES)
            || self
                .reservation
                .as_str()
                .strip_prefix("dispatch-")
                .is_none_or(|hash| {
                    hash.len() != 64
                        || !hash
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                })
        {
            return Err(refusal(
                "fleet_placement_source",
                "move",
                "move needs an exact fence, reservation effect ID and destination label",
            ));
        }
        Ok(())
    }
}

/// Check the exact live reservation and reject any evidence of dispatch starting.
pub fn queued_move_source<'a>(
    attempts: &'a crate::AttemptLedger,
    work: &crate::ImplementationWork,
    request: &MoveRequest,
    now_ms: u64,
) -> crate::types::CoreResult<(
    &'a crate::ImplementationAttempt,
    &'a crate::ImplementationDispatchPlan,
)> {
    request.validate()?;
    let stale = || {
        refusal(
            "fleet_placement_stale",
            "move",
            "attempt, fence, reservation or work revision changed",
        )
    };
    let attempt = attempts
        .get(&request.attempt)
        .filter(|attempt| attempts.is_current(&attempt.identity, request.fence, now_ms))
        .ok_or_else(stale)?;
    let reservation = attempt
        .dispatch
        .as_ref()
        .filter(|reservation| reservation.effect_id == request.reservation)
        .ok_or_else(stale)?;
    if attempt.phase != crate::AttemptPhase::Claimed
        || attempt.workflow.is_some()
        || attempt.dispatch_request_binding.is_some()
        || attempts.dispatch_requires_recovery(&attempt.identity)
        || attempts
            .unresolved()
            .any(|prior| prior.canonical_key == attempt.canonical_key)
    {
        return Err(refusal(
            "fleet_placement_source",
            "move",
            "attempt already has execution or unresolved launch evidence",
        ));
    }
    if attempt.superseded_by.is_some()
        || work.revision != attempt.work_revision
        || work.identity()? != attempt.work_identity
    {
        return Err(stale());
    }
    let old = attempts
        .dispatch_plan(&request.attempt)
        .filter(|plan| {
            reservation.provider_profile.as_str() == crate::INTERACTIVE_PROVIDER_PROFILE
                && plan.provider_profile == reservation.provider_profile
                && plan.execution.is_none()
        })
        .ok_or_else(|| {
            refusal(
                "fleet_placement_source",
                "move",
                "move requires a retained native interactive reservation",
            )
        })?;
    if crate::admit_dispatch_plan(work, attempt, old)? != reservation.plan {
        return Err(stale());
    }
    Ok((attempt, old))
}
