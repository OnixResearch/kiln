use alloc::string::ToString;

/// Typed input for [`answer`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecisionAnswerInput<'a> {
    pub identity: &'a crate::types::ContentId,
    pub text: &'a str,
    pub by: &'a str,
    pub is_operator: bool,
    pub now_ms: u64,
}

/// Deterministic decision identity over the session, attempt, question and raise time.
pub fn decision_identity(
    session: &crate::types::ContentId,
    attempt: &crate::types::ContentId,
    question: &str,
    raised_ms: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(
        &mut bytes,
        super::FLEET_DECISION_SCHEMA,
        "decision.identity",
    )?;
    crate::support::push_field(&mut bytes, session.as_str(), "decision.identity")?;
    crate::support::push_field(&mut bytes, attempt.as_str(), "decision.identity")?;
    crate::support::push_field(&mut bytes, question, "decision.identity")?;
    bytes.extend_from_slice(&raised_ms.to_be_bytes());
    crate::support::content_identity(&bytes)
}

// r[impl kiln.fleet.decisions]
/// Raise a decision for a session. One decision per session is open at a time.
pub fn raise(
    ledger: &super::DecisionLedger,
    session: &crate::types::ContentId,
    attempt: &crate::types::ContentId,
    question: &str,
    now_ms: u64,
) -> crate::types::CoreResult<(super::DecisionLedger, super::Decision)> {
    session.validate()?;
    attempt.validate()?;
    if !bounded_text(question, super::MAX_QUESTION_BYTES) {
        return Err(crate::support::refusal(
            "fleet_decision_question",
            "question",
            "question is empty, oversized or contains NUL",
        ));
    }
    if ledger.open_for_session(session).is_some() {
        return Err(crate::support::refusal(
            "fleet_decision_open",
            "session",
            "the session already has an open decision",
        ));
    }
    let identity = decision_identity(session, attempt, question, now_ms)?;
    if ledger.decisions.contains_key(&identity) {
        return Err(crate::support::refusal(
            "fleet_decision_identity",
            "decision.identity",
            "decision identity already exists",
        ));
    }
    let decision = super::Decision {
        identity: identity.clone(),
        session: session.clone(),
        attempt: attempt.clone(),
        question: question.to_string(),
        raised_ms: now_ms,
        answer: None,
        closed_ms: None,
    };
    let mut next = ledger.clone();
    next.decisions.insert(identity, decision.clone());
    Ok((next, decision))
}

// r[impl kiln.fleet.decisions]
/// Record the one operator answer to an open decision and return the prompt text.
pub fn answer(
    ledger: &super::DecisionLedger,
    input: &DecisionAnswerInput<'_>,
) -> crate::types::CoreResult<(super::DecisionLedger, alloc::string::String)> {
    if !input.is_operator {
        return Err(crate::support::refusal(
            "fleet_decision_operator",
            "by",
            "only an operator machine may answer a decision",
        ));
    }
    if !crate::support::bounded_token(input.by, super::MAX_ANSWERER_BYTES) {
        return Err(crate::support::refusal(
            "fleet_decision_answer",
            "by",
            "answerer is empty, oversized or malformed",
        ));
    }
    if !bounded_text(input.text, super::MAX_ANSWER_BYTES) {
        return Err(crate::support::refusal(
            "fleet_decision_answer",
            "text",
            "answer is empty, oversized or contains NUL",
        ));
    }
    let decision = ledger.decisions.get(input.identity).ok_or_else(|| {
        crate::support::refusal(
            "fleet_decision_unknown",
            "identity",
            "no such fleet decision",
        )
    })?;
    if decision.answer.is_some() {
        return Err(crate::support::refusal(
            "fleet_decision_answered",
            "identity",
            "the decision already has an answer",
        ));
    }
    if decision.closed_ms.is_some() {
        return Err(crate::support::refusal(
            "fleet_decision_closed",
            "identity",
            "the decision closed because its session ended",
        ));
    }
    let mut answered = decision.clone();
    answered.answer = Some(super::Answer {
        text: input.text.to_string(),
        by: input.by.to_string(),
        at_ms: input.now_ms,
    });
    let prompt = answer_prompt(&answered).ok_or_else(|| {
        crate::support::refusal(
            "fleet_decision_answer",
            "text",
            "answer could not be rendered",
        )
    })?;
    let mut next = ledger.clone();
    next.decisions.insert(input.identity.clone(), answered);
    Ok((next, prompt))
}

/// Close every open decision whose session has ended or is no longer recorded.
#[must_use]
pub fn close_for_ended_sessions(
    ledger: &super::DecisionLedger,
    sessions: &crate::session::SessionLedger,
    now_ms: u64,
) -> (
    super::DecisionLedger,
    alloc::vec::Vec<crate::types::ContentId>,
) {
    let mut next = ledger.clone();
    let mut closed = alloc::vec::Vec::with_capacity(next.decisions.len());
    for decision in next.decisions.values_mut() {
        let is_ended = sessions
            .sessions
            .get(&decision.session)
            .is_none_or(|session| session.state.is_ended());
        if decision.is_open() && is_ended {
            decision.closed_ms = Some(now_ms);
            closed.push(decision.identity.clone());
        }
    }
    (next, closed)
}

/// Close any open stale-observation decision for `session` once a fresh observation arrives.
#[must_use]
pub fn close_stale_for_session(
    ledger: &super::DecisionLedger,
    session: &crate::types::ContentId,
    now_ms: u64,
) -> (
    super::DecisionLedger,
    alloc::vec::Vec<crate::types::ContentId>,
) {
    let mut next = ledger.clone();
    let mut closed = alloc::vec::Vec::with_capacity(next.decisions.len());
    for decision in next.decisions.values_mut() {
        if &decision.session == session
            && decision.is_open()
            && super::is_stale_observation_decision(decision)
        {
            decision.closed_ms = Some(now_ms);
            closed.push(decision.identity.clone());
        }
    }
    (next, closed)
}

/// The prompt that delivers an answered decision to its session, or `None`.
#[must_use]
pub fn answer_prompt(decision: &super::Decision) -> Option<alloc::string::String> {
    let answer = decision.answer.as_ref()?;
    Some(alloc::format!(
        "Kiln relays an operator answer to the question raised for this attempt.\n\nQuestion:\n{}\n\nOperator answer (from {}):\n{}\n\nContinue the attempt under the same rules. When the work is done, commit on your branch and hand off as instructed.\n",
        decision.question,
        answer.by,
        answer.text,
    ))
}

fn bounded_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty() && value.len() <= maximum && !value.contains('\0')
}
