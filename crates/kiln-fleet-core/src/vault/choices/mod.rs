//! Operator decisions for sessions that need a human.

mod ops;
#[cfg(test)]
mod tests;

pub use ops::{
    DecisionAnswerInput, answer, answer_prompt, close_for_ended_sessions, close_stale_for_session,
    decision_identity, raise,
};

pub const FLEET_DECISION_SCHEMA: &str = "kiln.fleet-decision.v1";
pub const MAX_QUESTION_BYTES: usize = 2048;
pub const MAX_ANSWER_BYTES: usize = 4096;
pub const MAX_ANSWERER_BYTES: usize = 128;
/// Phrase identifying a stale-observation decision raised by the tick planner.
pub const STALE_OBSERVATION_QUESTION_MARKER: &str = "has been unobserved for ";

/// Operator action parsed from an answer to a stale-observation decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StaleDecisionAction {
    KeepWaiting,
    Cancel,
    LetLeaseLapse,
}

/// Whether `decision` was raised for a stale session observation.
#[must_use]
pub fn is_stale_observation_decision(decision: &Decision) -> bool {
    is_stale_observation_question(&decision.question)
}

/// Whether `question` is a stale-observation decision prompt.
#[must_use]
pub fn is_stale_observation_question(question: &str) -> bool {
    question.contains(STALE_OBSERVATION_QUESTION_MARKER)
}

/// Parse an operator answer to a stale-observation decision.
#[must_use]
pub fn parse_stale_decision_action(text: &str) -> Option<StaleDecisionAction> {
    let normalized = text.trim().to_ascii_lowercase();
    if normalized.starts_with("keep waiting") || normalized == "wait" {
        Some(StaleDecisionAction::KeepWaiting)
    } else if normalized.starts_with("cancel") {
        Some(StaleDecisionAction::Cancel)
    } else if normalized.starts_with("let the lease lapse")
        || normalized.starts_with("let lease lapse")
        || normalized == "lapse"
    {
        Some(StaleDecisionAction::LetLeaseLapse)
    } else {
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub text: alloc::string::String,
    /// The authenticated operator machine that answered.
    pub by: alloc::string::String,
    pub at_ms: u64,
}

/// One raised decision.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub identity: crate::types::ContentId,
    pub session: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub question: alloc::string::String,
    pub raised_ms: u64,
    pub answer: Option<Answer>,
    #[serde(default = "crate::support::none")]
    pub closed_ms: Option<u64>,
}

impl Decision {
    /// Neither answered nor closed.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.answer.is_none() && self.closed_ms.is_none()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionLedger {
    pub decisions: alloc::collections::BTreeMap<crate::types::ContentId, Decision>,
}

impl DecisionLedger {
    /// The open decision for `session`, if any. There is at most one.
    #[must_use]
    pub fn open_for_session(&self, session: &crate::types::ContentId) -> Option<&Decision> {
        self.decisions
            .values()
            .find(|decision| &decision.session == session && decision.is_open())
    }

    /// The most recently raised answered decision for `session`.
    #[must_use]
    pub fn latest_answered(&self, session: &crate::types::ContentId) -> Option<&Decision> {
        self.decisions
            .values()
            .filter(|decision| &decision.session == session && decision.answer.is_some())
            .max_by(|left, right| {
                left.raised_ms
                    .cmp(&right.raised_ms)
                    .then_with(|| left.identity.cmp(&right.identity))
            })
    }
}
