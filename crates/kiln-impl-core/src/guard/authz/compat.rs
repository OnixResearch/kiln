//! Explicit local-operator compatibility authority implementation.

use alloc::string::ToString;

/// Maximum live sessions retained by one adapter.
pub const MAX_AUTHORITY_SESSIONS: usize = 64;

struct LocalOperatorSession {
    request: super::envelope::AuthorityRequest,
    principal: alloc::string::String,
}

/// Explicit local-operator compatibility guard.
///
/// This guard admits only the selected local-operator principal. It denies
/// projection-enabled routes, verified credentials and every missing profile.
pub struct LocalOperatorAuthority {
    operator: alloc::string::String,
    projection_enabled: bool,
    sessions: alloc::collections::BTreeMap<u64, LocalOperatorSession>,
    next_session: u64,
    decisions: alloc::vec::Vec<super::verdict::AuthorityDecision>,
}

impl core::fmt::Debug for LocalOperatorAuthority {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("LocalOperatorAuthority")
            .field("operator", &self.operator)
            .field("projection_enabled", &self.projection_enabled)
            .field("sessions", &self.sessions.len())
            .field("decisions", &self.decisions.len())
            .finish_non_exhaustive()
    }
}

impl LocalOperatorAuthority {
    /// Select the local-operator compatibility profile explicitly.
    ///
    /// # Errors
    /// Returns a diagnostic for an invalid operator identity.
    pub fn new(
        operator: impl Into<alloc::string::String>,
        projection_enabled: bool,
    ) -> crate::types::CoreResult<Self> {
        let operator = operator.into();
        if !kiln_ci_core::authority_types::valid_authority_text(&operator) {
            return Err(crate::types::Diagnostic::new(
                "authority_local_operator",
                "operator",
                "local operator must be bounded non-empty trimmed ASCII",
            ));
        }
        Ok(Self {
            operator,
            projection_enabled,
            sessions: alloc::collections::BTreeMap::new(),
            next_session: 1,
            decisions: alloc::vec::Vec::new(),
        })
    }

    fn policy_reference(&self) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.local-operator-policy.v1");
        hasher.update(self.operator.as_bytes());
        hasher.update(&[u8::from(self.projection_enabled)]);
        alloc::format!("local-operator:{}", hasher.finalize().to_hex())
    }

    fn upstream_reference(
        &self,
        request: &super::envelope::AuthorityRequest,
    ) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.local-operator-decision.v1");
        hasher.update(self.operator.as_bytes());
        hasher.update(request.digest_hex().as_bytes());
        hasher.finalize().to_hex().to_string()
    }

    fn record(
        &mut self,
        decision: super::verdict::AuthorityDecision,
    ) -> super::verdict::AuthorityDecision {
        if self.decisions.len() >= super::envelope::MAX_AUTHORITY_DECISIONS {
            self.decisions.remove(0);
        }
        self.decisions.push(decision.clone());
        decision
    }

    fn allowed(
        &self,
        request: &super::envelope::AuthorityRequest,
        session: u64,
    ) -> super::verdict::AuthorityDecision {
        super::verdict::AuthorityDecision::allowed(
            request,
            super::verdict::AllowedDecisionInput {
                session: kiln_ci_core::authority_types::AuthoritySessionId(session),
                provenance: kiln_ci_core::authority_types::AuthorityProvenance::LocalOperator,
                principal: self.operator.clone(),
                audience: "local-operator".into(),
                generation: 0,
                policy_ref: self.policy_reference(),
                upstream_decision: self.upstream_reference(request),
            },
        )
    }

    fn find_session(&self, request: &super::envelope::AuthorityRequest) -> Option<u64> {
        let digest = request.digest_hex();
        self.sessions
            .iter()
            .find(|(_, live)| live.request.digest_hex() == digest)
            .map(|(id, _)| *id)
    }

    fn check_profile(
        &self,
        request: &super::envelope::AuthorityRequest,
        profile: &kiln_ci_core::authority_types::AuthorityProfile,
        currentness: kiln_ci_core::authority_types::AttemptCurrentness,
    ) -> Option<super::verdict::AuthorityDenialReason> {
        if request.validate().is_err() {
            return Some(super::verdict::AuthorityDenialReason::RequestInvalid);
        }
        if currentness != kiln_ci_core::authority_types::AttemptCurrentness::Current {
            return Some(super::verdict::AuthorityDenialReason::AttemptNotCurrent);
        }
        let kiln_ci_core::authority_types::AuthorityProfile::LocalOperator { operator } = profile
        else {
            return Some(match profile {
                kiln_ci_core::authority_types::AuthorityProfile::Missing => {
                    super::verdict::AuthorityDenialReason::MissingEvidence
                }
                kiln_ci_core::authority_types::AuthorityProfile::VerifiedUcan(_)
                | kiln_ci_core::authority_types::AuthorityProfile::LocalOperator { .. } => {
                    super::verdict::AuthorityDenialReason::VerifierUnavailable
                }
            });
        };
        if self.projection_enabled {
            return Some(super::verdict::AuthorityDenialReason::ProjectionRequiresOperator);
        }
        if operator != &self.operator {
            return Some(super::verdict::AuthorityDenialReason::PrincipalMismatch);
        }
        None
    }
}

// r[impl kiln.implementation.authority.compatibility]
#[allow(clippy::result_large_err)]
impl super::verdict::ProtectedAuthority for LocalOperatorAuthority {
    fn admit(
        &mut self,
        request: &super::envelope::AuthorityRequest,
        profile: &kiln_ci_core::authority_types::AuthorityProfile,
        currentness: kiln_ci_core::authority_types::AttemptCurrentness,
        now_unix_s: u64,
    ) -> core::result::Result<super::verdict::AuthorityDecision, super::verdict::AuthorityDecision>
    {
        if let Some(reason) = self.check_profile(request, profile, currentness) {
            return Err(self.record(super::verdict::AuthorityDecision::deny(request, reason)));
        }
        if let Some(existing) = self.find_session(request) {
            return match self.revalidate(
                kiln_ci_core::authority_types::AuthoritySessionId(existing),
                request,
                currentness,
                now_unix_s,
            ) {
                Ok(()) => Ok(self.allowed(request, existing)),
                Err(decision) => Err(decision),
            };
        }
        if self.sessions.len() >= MAX_AUTHORITY_SESSIONS
            && let Some(oldest) = self.sessions.keys().next().copied()
        {
            self.sessions.remove(&oldest);
        }
        let id = self.next_session;
        self.next_session = self.next_session.saturating_add(1);
        let decision = self.allowed(request, id);
        self.sessions.insert(
            id,
            LocalOperatorSession {
                request: request.clone(),
                principal: self.operator.clone(),
            },
        );
        Ok(self.record(decision))
    }

    fn revalidate(
        &mut self,
        session: kiln_ci_core::authority_types::AuthoritySessionId,
        request: &super::envelope::AuthorityRequest,
        currentness: kiln_ci_core::authority_types::AttemptCurrentness,
        _now_unix_s: u64,
    ) -> core::result::Result<(), super::verdict::AuthorityDecision> {
        if currentness != kiln_ci_core::authority_types::AttemptCurrentness::Current {
            self.sessions.remove(&session.0);
            return Err(self.record(super::verdict::AuthorityDecision::deny(
                request,
                super::verdict::AuthorityDenialReason::AttemptNotCurrent,
            )));
        }
        let Some(live) = self.sessions.get(&session.0) else {
            return Err(self.record(super::verdict::AuthorityDecision::deny(
                request,
                super::verdict::AuthorityDenialReason::SessionNotFound,
            )));
        };
        if live.request.digest_hex() != request.digest_hex()
            || live.request.operation != request.operation
            || live.principal != self.operator
        {
            self.sessions.remove(&session.0);
            return Err(self.record(super::verdict::AuthorityDecision::deny(
                request,
                super::verdict::AuthorityDenialReason::BindingMismatch,
            )));
        }
        let decision = self.allowed(request, session.0);
        self.record(decision);
        Ok(())
    }

    fn close(&mut self, session: kiln_ci_core::authority_types::AuthoritySessionId) {
        self.sessions.remove(&session.0);
    }

    fn decisions(&self) -> &[super::verdict::AuthorityDecision] {
        &self.decisions
    }
}
